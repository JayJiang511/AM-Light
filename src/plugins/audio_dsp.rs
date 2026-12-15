//! In-process lock-free real-time audio DSP node chain, `AutoEQ` parametric EQ processor,
//! and standard CLAP 1.x (C-ABI) native plugin host (Phase 5).
//!
//! # Real-time safety contract
//! - Audio render threads (`process_native_pcm`, `process_binaural_pcm`, and
//!   [`DspBusProcessor::process_interleaved_f32`]) never acquire a blocking mutex, never
//!   allocate on the heap, and never invoke `Drop` / `free()` on an old DSP chain.
//! - Chain swaps publish a boxed chain through an atomic pointer; replaced chains are
//!   pushed into a bounded wait-free retired ring and dropped strictly on the control thread.
//! - Parameter updates traverse [`SpscParamQueue`] using `Acquire`/`Release` ordering with
//!   zero mutexes or allocations on `push`/`pop`.
//! - Every sample produced by an active chain is sanitized (non-finite -> `0.0`, clamped to
//!   `[-4.0, 4.0]`) before being handed to WASAPI.
//! - Third-party `.clap` binaries are gated behind both [`crate::plugins::safe_mode_policy`]
//!   (`bypass_native_dsp`, backed by [`crate::plugins::BootCrashGuard`]) and explicit user
//!   trust confirmation before `LoadLibraryExW` is ever invoked.

use crate::plugins::{safe_mode_policy, PluginRegistry, SafeModePolicy};
use serde::{Deserialize, Serialize};
use std::cell::UnsafeCell;
use std::f64::consts::PI;
use std::ffi::{c_char, c_void, CStr, CString};
use std::mem::MaybeUninit;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{
    AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering,
};
use std::sync::Mutex;

/// Default processing sample rate used prior to observing a live audio stream.
pub const DSP_DEFAULT_SAMPLE_RATE: u32 = 48_000;
/// Maximum interleaved channel count supported by the in-process DSP host.
pub const DSP_MAX_CHANNELS: usize = 8;
/// Maximum frame count processed in a single pre-allocated DSP block chunk.
pub const DSP_MAX_BLOCK_FRAMES: usize = 8192;
/// Fixed power-of-two capacity of [`SpscParamQueue`].
pub const DSP_PARAM_QUEUE_CAPACITY: usize = 256;
/// Maximum number of enabled parametric EQ bands in an [`AutoEqPreset`] / [`AutoEqNode`].
pub const MAX_AUTOEQ_BANDS: usize = 32;

/// Parameter ID for [`AutoEqNode`] master preamp gain (dB, clamped to `[-24.0, 12.0]`).
pub const AUTOEQ_PARAM_PREAMP_DB: u32 = 0;
/// Base parameter ID for [`AutoEqNode`] per-band gain (`100 + band_index`, dB).
pub const AUTOEQ_PARAM_BAND_GAIN_BASE: u32 = 100;

const MIN_SAMPLE_RATE: u32 = 8_000;
const RETIRED_RING_CAPACITY: usize = 16;
const CLAP_MAX_PENDING_EVENTS: usize = 256;
const AUTOEQ_PREAMP_RAMP_FRAMES: usize = 64;
const AUTOEQ_PREAMP_MIN_DB: f32 = -24.0;
const AUTOEQ_PREAMP_MAX_DB: f32 = 12.0;
const AUTOEQ_BAND_GAIN_MIN_DB: f32 = -36.0;
const AUTOEQ_BAND_GAIN_MAX_DB: f32 = 36.0;
const AUTOEQ_Q_MIN: f32 = 0.05;
const AUTOEQ_Q_MAX: f32 = 50.0;
const AUTOEQ_DEFAULT_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

const _: () = assert!(DSP_PARAM_QUEUE_CAPACITY >= 2 && DSP_PARAM_QUEUE_CAPACITY.is_power_of_two());
const _: () = assert!(RETIRED_RING_CAPACITY >= 2 && RETIRED_RING_CAPACITY.is_power_of_two());

// ---------------------------------------------------------------------------
// 1. Lock-Free RealtimeDspNode Trait
// ---------------------------------------------------------------------------

/// In-process real-time audio processing node.
///
/// `prepare` runs on the control thread prior to activation and may allocate.
/// `process_interleaved_f32` and `set_param` run on the audio render thread and
/// must be lock-free and allocation-free.
pub trait RealtimeDspNode: Send {
    fn id(&self) -> &str;
    fn prepare(&mut self, sample_rate: u32, channels: u16, max_block_frames: usize);
    fn process_interleaved_f32(&mut self, samples: &mut [f32], channels: usize);
    fn set_param(&mut self, param_id: u32, value: f64);
    fn latency_frames(&self) -> u32 {
        0
    }
    fn reset(&mut self) {}

    /// Optional real-time-safe format adaptation (e.g., recomputing inline biquad
    /// coefficients when the host sample rate changes without allocating or calling
    /// into non-RT plugin lifecycle hooks). Returns `true` if handled in place.
    fn try_reprepare_realtime(&mut self, _sample_rate: u32, _channels: u16) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// 2. Wait-Free SPSC Parameter Queue & Retired Chain Ring
// ---------------------------------------------------------------------------

/// Single lock-free parameter update targeting node `node_index` in a DSP chain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DspParamUpdate {
    pub node_index: u16,
    pub param_id: u32,
    pub value: f64,
}

#[repr(align(64))]
struct CachePadded<T>(T);

/// Fixed-capacity wait-free single-producer, single-consumer (SPSC) ring buffer for
/// [`DspParamUpdate`] messages.
///
/// # Concurrency contract
/// At most one thread may call [`push`](Self::push) concurrently, and at most one
/// thread may call [`pop`](Self::pop) concurrently.
pub struct SpscParamQueue {
    buf: UnsafeCell<[MaybeUninit<DspParamUpdate>; DSP_PARAM_QUEUE_CAPACITY]>,
    head: CachePadded<AtomicUsize>,
    tail: CachePadded<AtomicUsize>,
}

// SAFETY: `head` is written only by the single consumer and `tail` only by the single
// producer; slots strictly between `head` and `tail` are transferred via Release/Acquire
// synchronization, and `DspParamUpdate` is `Copy + Send`.
unsafe impl Send for SpscParamQueue {}
unsafe impl Sync for SpscParamQueue {}

impl SpscParamQueue {
    pub const CAPACITY: usize = DSP_PARAM_QUEUE_CAPACITY;

    /// Creates an empty parameter queue with zero heap allocations.
    pub const fn new() -> Self {
        Self {
            buf: UnsafeCell::new([MaybeUninit::uninit(); DSP_PARAM_QUEUE_CAPACITY]),
            head: CachePadded(AtomicUsize::new(0)),
            tail: CachePadded(AtomicUsize::new(0)),
        }
    }

    /// Returns the fixed capacity of the queue.
    #[inline]
    pub const fn capacity(&self) -> usize {
        Self::CAPACITY
    }

    /// Enqueues `update` without blocking or allocating. Returns `false` if full.
    #[inline]
    pub fn push(&self, update: DspParamUpdate) -> bool {
        let tail = self.tail.0.load(Ordering::Relaxed);
        let head = self.head.0.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= DSP_PARAM_QUEUE_CAPACITY {
            return false;
        }
        let slot = tail & (DSP_PARAM_QUEUE_CAPACITY - 1);
        // SAFETY: Producer owns slots in `[tail, head + N)` exclusively; consumer only
        // reads after observing the incremented `tail` with `Acquire`.
        unsafe {
            (*self.buf.get()).get_unchecked_mut(slot).write(update);
        }
        self.tail.0.store(tail.wrapping_add(1), Ordering::Release);
        true
    }

    /// Dequeues the oldest [`DspParamUpdate`] without blocking or allocating.
    #[inline]
    pub fn pop(&self) -> Option<DspParamUpdate> {
        self.pop_with_seq().map(|(_, item)| item)
    }

    #[inline]
    fn pop_with_seq(&self) -> Option<(usize, DspParamUpdate)> {
        let head = self.head.0.load(Ordering::Relaxed);
        let tail = self.tail.0.load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        let slot = head & (DSP_PARAM_QUEUE_CAPACITY - 1);
        // SAFETY: Producer finished writing `slot` before the `Release` store to `tail`,
        // synchronized with our `Acquire` load above.
        let item = unsafe { (*self.buf.get()).get_unchecked(slot).assume_init_read() };
        self.head.0.store(head.wrapping_add(1), Ordering::Release);
        Some((head, item))
    }

    /// Returns the current monotonic producer cursor (caller must be the single producer).
    #[inline]
    fn producer_cursor(&self) -> usize {
        self.tail.0.load(Ordering::Relaxed)
    }

    /// Returns an approximate snapshot of queued item count.
    #[inline]
    pub fn len(&self) -> usize {
        let head = self.head.0.load(Ordering::Acquire);
        let tail = self.tail.0.load(Ordering::Acquire);
        tail.wrapping_sub(head).min(DSP_PARAM_QUEUE_CAPACITY)
    }

    /// Returns `true` if no updates are currently queued.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for SpscParamQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// Ordered sequence of active DSP nodes owned exclusively by one [`DspBusProcessor`].
pub struct DspChain {
    nodes: Vec<Box<dyn RealtimeDspNode>>,
    prepared_sample_rate: u32,
    prepared_channels: u16,
    prepared_max_block: usize,
    total_latency_frames: u32,
    min_param_seq: usize,
}

impl DspChain {
    fn new(
        mut nodes: Vec<Box<dyn RealtimeDspNode>>,
        sample_rate: u32,
        channels: u16,
        max_block_frames: usize,
        min_param_seq: usize,
    ) -> Self {
        let sr = sample_rate.max(MIN_SAMPLE_RATE);
        let ch = (channels as usize).clamp(1, DSP_MAX_CHANNELS) as u16;
        let max_block = max_block_frames.clamp(1, DSP_MAX_BLOCK_FRAMES);
        let mut total_latency: u32 = 0;
        for node in &mut nodes {
            node.prepare(sr, ch, max_block);
            total_latency = total_latency.saturating_add(node.latency_frames());
        }
        Self {
            nodes,
            prepared_sample_rate: sr,
            prepared_channels: ch,
            prepared_max_block: max_block,
            total_latency_frames: total_latency,
            min_param_seq,
        }
    }

    #[inline]
    fn apply_param(&mut self, update: DspParamUpdate) {
        if let Some(node) = self.nodes.get_mut(update.node_index as usize) {
            node.set_param(update.param_id, update.value);
        }
    }

    #[inline]
    fn process(&mut self, samples: &mut [f32], sample_rate: u32, channels: usize) -> bool {
        let ch_u16 = channels as u16;
        let mut mismatch = false;
        if self.prepared_sample_rate != sample_rate || self.prepared_channels != ch_u16 {
            let mut all_handled = true;
            for node in &mut self.nodes {
                if !node.try_reprepare_realtime(sample_rate, ch_u16) {
                    all_handled = false;
                }
            }
            if all_handled {
                self.prepared_sample_rate = sample_rate;
                self.prepared_channels = ch_u16;
            } else {
                mismatch = true;
            }
        }
        for node in &mut self.nodes {
            node.process_interleaved_f32(samples, channels);
        }
        sanitize_samples(samples);
        mismatch
    }
}

/// Sanitizes every output sample in place so misbehaving third-party DSP nodes can never
/// emit `NaN`/`Inf` or extreme amplitudes to WASAPI.
#[inline]
pub fn sanitize_samples(samples: &mut [f32]) {
    for s in samples.iter_mut() {
        if !s.is_finite() {
            *s = 0.0;
        } else if *s > 4.0 {
            *s = 4.0;
        } else if *s < -4.0 {
            *s = -4.0;
        }
    }
}

/// Bounded SPSC ring used to hand retired `Box<DspChain>` raw pointers from the audio
/// thread back to the control thread without ever calling `Drop` on the audio thread.
struct RetiredChainRing {
    slots: UnsafeCell<[*mut DspChain; RETIRED_RING_CAPACITY]>,
    head: CachePadded<AtomicUsize>,
    tail: CachePadded<AtomicUsize>,
}

// SAFETY: `push` is called only by whoever owns the audio `active` slot (serialized via
// `audio_busy`), and `pop` is called only by the control thread holding `control_lock`
// (or `&mut self` in `Drop`). Raw pointers carry unique ownership of `Box<DspChain>`.
unsafe impl Send for RetiredChainRing {}
unsafe impl Sync for RetiredChainRing {}

impl RetiredChainRing {
    const fn new() -> Self {
        Self {
            slots: UnsafeCell::new([null_mut(); RETIRED_RING_CAPACITY]),
            head: CachePadded(AtomicUsize::new(0)),
            tail: CachePadded(AtomicUsize::new(0)),
        }
    }

    #[inline]
    fn is_full(&self) -> bool {
        let tail = self.tail.0.load(Ordering::Relaxed);
        let head = self.head.0.load(Ordering::Acquire);
        tail.wrapping_sub(head) >= RETIRED_RING_CAPACITY
    }

    #[inline]
    fn len(&self) -> usize {
        let head = self.head.0.load(Ordering::Acquire);
        let tail = self.tail.0.load(Ordering::Acquire);
        tail.wrapping_sub(head).min(RETIRED_RING_CAPACITY)
    }

    #[inline]
    fn push(&self, ptr: *mut DspChain) -> bool {
        debug_assert!(!ptr.is_null());
        let tail = self.tail.0.load(Ordering::Relaxed);
        let head = self.head.0.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= RETIRED_RING_CAPACITY {
            return false;
        }
        let idx = tail & (RETIRED_RING_CAPACITY - 1);
        // SAFETY: Producer holds exclusive access to `idx` until `tail` advances.
        unsafe {
            *(*self.slots.get()).get_unchecked_mut(idx) = ptr;
        }
        self.tail.0.store(tail.wrapping_add(1), Ordering::Release);
        true
    }

    #[inline]
    fn pop(&self) -> Option<*mut DspChain> {
        let head = self.head.0.load(Ordering::Relaxed);
        let tail = self.tail.0.load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        let idx = head & (RETIRED_RING_CAPACITY - 1);
        // SAFETY: Producer wrote `idx` before advancing `tail` with `Release`.
        let ptr = unsafe { *(*self.slots.get()).get_unchecked(idx) };
        self.head.0.store(head.wrapping_add(1), Ordering::Release);
        Some(ptr)
    }
}

impl Drop for RetiredChainRing {
    fn drop(&mut self) {
        while let Some(ptr) = self.pop() {
            if !ptr.is_null() {
                // SAFETY: Each pointer in `slots` was produced by `Box::into_raw`.
                drop(unsafe { Box::from_raw(ptr) });
            }
        }
    }
}

#[inline]
fn pending_none_ptr() -> *mut DspChain {
    null_mut()
}

#[inline]
fn pending_clear_ptr() -> *mut DspChain {
    // `DspChain` has alignment >= align_of::<usize>() >= 4, so address 1 is never a valid Box.
    const { assert!(std::mem::align_of::<DspChain>() >= 2) };
    std::ptr::without_provenance_mut(1)
}

#[inline]
fn is_valid_chain_ptr(ptr: *mut DspChain) -> bool {
    !ptr.is_null() && ptr != pending_clear_ptr()
}

struct AudioBusyGuard<'a>(&'a AtomicBool);

impl Drop for AudioBusyGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Independent lock-free DSP bus hosting an active [`DspChain`], wait-free parameter
/// queue, and deferred control-thread chain reclamation.
pub struct DspBusProcessor {
    control_lock: Mutex<()>,
    params: SpscParamQueue,
    pending: AtomicPtr<DspChain>,
    retired: RetiredChainRing,
    audio_busy: AtomicBool,
    active: UnsafeCell<Option<Box<DspChain>>>,
    logical_active: AtomicBool,
    latency_frames: AtomicU32,
    node_count: AtomicU32,
    observed_sample_rate: AtomicU32,
    observed_channels: AtomicU32,
    format_mismatch: AtomicBool,
    generation: AtomicU64,
}

// SAFETY: `active` is exclusively accessed while `audio_busy` transitions `false -> true`
// (or in `Drop` with `&mut self`); all control mutations serialize through `control_lock`.
unsafe impl Send for DspBusProcessor {}
unsafe impl Sync for DspBusProcessor {}

impl DspBusProcessor {
    /// Creates an inactive DSP bus with zero heap allocations.
    pub const fn new() -> Self {
        Self {
            control_lock: Mutex::new(()),
            params: SpscParamQueue::new(),
            pending: AtomicPtr::new(null_mut()),
            retired: RetiredChainRing::new(),
            audio_busy: AtomicBool::new(false),
            active: UnsafeCell::new(None),
            logical_active: AtomicBool::new(false),
            latency_frames: AtomicU32::new(0),
            node_count: AtomicU32::new(0),
            observed_sample_rate: AtomicU32::new(DSP_DEFAULT_SAMPLE_RATE),
            observed_channels: AtomicU32::new(2),
            format_mismatch: AtomicBool::new(false),
            generation: AtomicU64::new(0),
        }
    }

    fn lock_control(&self) -> std::sync::MutexGuard<'_, ()> {
        self.control_lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn reclaim_retired_locked(&self) -> usize {
        let mut count = 0usize;
        while let Some(ptr) = self.retired.pop() {
            if is_valid_chain_ptr(ptr) {
                // SAFETY: `ptr` was created via `Box::into_raw` when installed.
                drop(unsafe { Box::from_raw(ptr) });
                count += 1;
            }
        }
        count
    }

    /// Prepares `nodes` on the control thread using the last observed bus stream format
    /// (default `48_000 Hz`, stereo, `8192` max frames) and publishes the new chain for
    /// lock-free swap on the next audio callback.
    ///
    /// Passing an empty `Vec` clears the bus via [`clear_chain`](Self::clear_chain).
    pub fn install_chain(&self, nodes: Vec<Box<dyn RealtimeDspNode>>) {
        let sr = self.observed_sample_rate.load(Ordering::Acquire).max(MIN_SAMPLE_RATE);
        let ch = (self.observed_channels.load(Ordering::Acquire) as usize)
            .clamp(1, DSP_MAX_CHANNELS) as u16;
        self.install_chain_for_format(nodes, sr, ch, DSP_MAX_BLOCK_FRAMES);
    }

    /// Prepares `nodes` on the control thread for an explicit `(sample_rate, channels,
    /// max_block_frames)` format and publishes the new chain atomically.
    pub fn install_chain_for_format(
        &self,
        nodes: Vec<Box<dyn RealtimeDspNode>>,
        sample_rate: u32,
        channels: u16,
        max_block_frames: usize,
    ) {
        if nodes.is_empty() {
            self.clear_chain();
            return;
        }
        let _guard = self.lock_control();
        self.reclaim_retired_locked();

        let min_param_seq = self.params.producer_cursor();
        let node_len = nodes.len().min(u32::MAX as usize) as u32;
        let chain = Box::new(DspChain::new(
            nodes,
            sample_rate,
            channels,
            max_block_frames,
            min_param_seq,
        ));
        let latency = chain.total_latency_frames;
        let prepared_max = chain.prepared_max_block;
        let _ = prepared_max;
        let raw = Box::into_raw(chain);

        self.latency_frames.store(latency, Ordering::Release);
        self.node_count.store(node_len, Ordering::Release);
        self.format_mismatch.store(false, Ordering::Release);
        self.generation.fetch_add(1, Ordering::Release);

        let prev_pending = self.pending.swap(raw, Ordering::AcqRel);
        self.logical_active.store(true, Ordering::Release);

        if is_valid_chain_ptr(prev_pending) {
            // Unconsumed previous pending chain — safe to drop directly on control thread.
            // SAFETY: `prev_pending` was removed atomically before the audio thread saw it.
            drop(unsafe { Box::from_raw(prev_pending) });
        }
        self.reclaim_retired_locked();
    }

    /// Clears the active chain. If no audio callback is currently executing, the active
    /// chain is retired and dropped immediately on the control thread (releasing any
    /// `.clap` library handles without waiting for another audio callback); otherwise the
    /// audio thread retires it into the ring at the end of its in-flight block.
    pub fn clear_chain(&self) {
        let _guard = self.lock_control();
        self.reclaim_retired_locked();

        self.logical_active.store(false, Ordering::Release);
        self.latency_frames.store(0, Ordering::Release);
        self.node_count.store(0, Ordering::Release);
        self.format_mismatch.store(false, Ordering::Release);
        self.generation.fetch_add(1, Ordering::Release);

        let prev_pending = self.pending.swap(pending_clear_ptr(), Ordering::SeqCst);
        if is_valid_chain_ptr(prev_pending) {
            // SAFETY: `prev_pending` was never acquired by the audio thread.
            drop(unsafe { Box::from_raw(prev_pending) });
        }

        // Dekker synchronization with `process_interleaved_f32`: if the audio thread is
        // idle, claim `active` briefly (no `Drop` inside the busy section) and move it
        // onto the retired ring so it is dropped right here on the control thread.
        if self
            .audio_busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            {
                let _busy = AudioBusyGuard(&self.audio_busy);
                self.consume_pending_clear_only_locked();
            }
        }
        self.reclaim_retired_locked();
    }

    /// Drops any retired chains left behind by the audio thread. Must be called from a
    /// non-realtime control thread. Returns the number of chains dropped.
    pub fn reclaim_retired(&self) -> usize {
        let _guard = self.lock_control();
        self.reclaim_retired_locked()
    }

    /// Enqueues a parameter update to the bus's wait-free SPSC queue.
    ///
    /// Returns `false` if the parameter queue is full (256 entries).
    pub fn enqueue_param(&self, update: DspParamUpdate) -> bool {
        let _guard = self.lock_control();
        self.params.push(update)
    }

    /// Returns `true` when a non-empty chain is logically installed on this bus.
    #[inline]
    pub fn is_active(&self) -> bool {
        self.logical_active.load(Ordering::Acquire)
    }

    /// Returns the aggregated latency (in frames) of the installed chain.
    #[inline]
    pub fn latency_frames(&self) -> u32 {
        self.latency_frames.load(Ordering::Acquire)
    }

    /// Returns the number of nodes in the installed chain.
    #[inline]
    pub fn node_count(&self) -> usize {
        self.node_count.load(Ordering::Acquire) as usize
    }

    /// Returns the last audio stream sample rate observed by this bus.
    #[inline]
    pub fn last_sample_rate_hz(&self) -> u32 {
        self.observed_sample_rate.load(Ordering::Acquire)
    }

    /// Returns the approximate number of queued parameter updates.
    #[inline]
    pub fn pending_param_len(&self) -> usize {
        self.params.len()
    }

    /// Returns the approximate number of retired chains awaiting control-thread drop.
    #[inline]
    pub fn retired_len(&self) -> usize {
        self.retired.len()
    }

    /// Returns `true` if the active chain could not adapt in-place to the current stream
    /// sample rate / channel count and should be re-installed on the control thread.
    #[inline]
    pub fn needs_reprepare(&self) -> bool {
        self.format_mismatch.load(Ordering::Acquire)
    }

    /// Swaps any pending chain into `active` (caller holds `audio_busy`).
    #[inline]
    fn poll_pending_swap_locked(&self) {
        let peek = self.pending.load(Ordering::Acquire);
        if peek.is_null() {
            return;
        }
        // SAFETY: Caller holds `audio_busy`.
        let active_slot = unsafe { &mut *self.active.get() };
        if active_slot.is_some() && self.retired.is_full() {
            // Defer swap rather than dropping an old chain on the audio thread.
            return;
        }
        let taken = self.pending.swap(pending_none_ptr(), Ordering::AcqRel);
        if taken.is_null() {
            return;
        }
        if let Some(old) = active_slot.take() {
            let pushed = self.retired.push(Box::into_raw(old));
            debug_assert!(pushed, "retired ring verified non-full before swap");
        }
        if taken != pending_clear_ptr() {
            // SAFETY: `taken` was produced by `Box::into_raw` and removed from `pending`.
            *active_slot = Some(unsafe { Box::from_raw(taken) });
        }
    }

    /// Consumes `pending` strictly when it holds `PENDING_CLEAR` (caller holds `audio_busy`).
    #[inline]
    fn consume_pending_clear_only_locked(&self) {
        let clear = pending_clear_ptr();
        if self.pending.load(Ordering::SeqCst) != clear {
            return;
        }
        // SAFETY: Caller holds `audio_busy`.
        let active_slot = unsafe { &mut *self.active.get() };
        if active_slot.is_some() && self.retired.is_full() {
            return;
        }
        if self
            .pending
            .compare_exchange(clear, pending_none_ptr(), Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            if let Some(old) = active_slot.take() {
                let pushed = self.retired.push(Box::into_raw(old));
                debug_assert!(pushed, "retired ring verified non-full before clear");
            }
        }
    }

    /// Processes interleaved `f32` PCM samples in place on the audio render thread.
    ///
    /// Strictly lock-free, allocation-free, and never calls `Drop` on replaced chains.
    #[inline]
    pub fn process_interleaved_f32(&self, samples: &mut [f32], sample_rate: u32, channels: usize) {
        if channels == 0 || channels > DSP_MAX_CHANNELS || samples.is_empty() {
            return;
        }
        let usable = (samples.len() / channels) * channels;
        if usable == 0 {
            return;
        }
        let samples = &mut samples[..usable];

        let sr = if sample_rate >= MIN_SAMPLE_RATE {
            sample_rate
        } else {
            DSP_DEFAULT_SAMPLE_RATE
        };
        if self.observed_sample_rate.load(Ordering::Relaxed) != sr {
            self.observed_sample_rate.store(sr, Ordering::Relaxed);
        }
        let ch_u32 = channels as u32;
        if self.observed_channels.load(Ordering::Relaxed) != ch_u32 {
            self.observed_channels.store(ch_u32, Ordering::Relaxed);
        }

        // Wait-free try-acquire so concurrent callers (which should not happen on a
        // single audio bus) degrade cleanly to bypass instead of blocking or causing UB.
        if self
            .audio_busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::Relaxed)
            .is_err()
        {
            return;
        }

        {
            let _busy = AudioBusyGuard(&self.audio_busy);
            self.poll_pending_swap_locked();

            // SAFETY: We hold `audio_busy`.
            let active_slot = unsafe { &mut *self.active.get() };
            match active_slot.as_mut() {
                Some(chain) => {
                    while let Some((seq, update)) = self.params.pop_with_seq() {
                        if (seq.wrapping_sub(chain.min_param_seq) as isize) >= 0 {
                            chain.min_param_seq = seq.wrapping_add(1);
                            chain.apply_param(update);
                        }
                    }
                    let mismatch = chain.process(samples, sr, channels);
                    if self.format_mismatch.load(Ordering::Relaxed) != mismatch {
                        self.format_mismatch.store(mismatch, Ordering::Relaxed);
                    }
                }
                None => {
                    while self.params.pop().is_some() {}
                }
            }
        }

        // Dekker re-check: if `clear_chain` posted `PENDING_CLEAR` while we held
        // `audio_busy`, retire `active` before returning (never dropping it here).
        if self.pending.load(Ordering::SeqCst) == pending_clear_ptr()
            && self
                .audio_busy
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::Relaxed)
                .is_ok()
        {
            let _busy = AudioBusyGuard(&self.audio_busy);
            self.consume_pending_clear_only_locked();
        }
    }
}

impl Default for DspBusProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for DspBusProcessor {
    fn drop(&mut self) {
        let pending = self.pending.swap(pending_none_ptr(), Ordering::AcqRel);
        if is_valid_chain_ptr(pending) {
            // SAFETY: Exclusive `&mut self` guarantees no audio thread is active.
            drop(unsafe { Box::from_raw(pending) });
        }
        let _ = self.active.get_mut().take();
        // `self.retired` drops any remaining chains automatically.
    }
}

// ---------------------------------------------------------------------------
// Global Buses & DspHost Control API
// ---------------------------------------------------------------------------

static GLOBAL_META_LOCK: Mutex<()> = Mutex::new(());
static CHAIN_ACTIVE: AtomicBool = AtomicBool::new(false);
static TOTAL_LATENCY_FRAMES: AtomicU32 = AtomicU32::new(0);
static LAST_SAMPLE_RATE_HZ: AtomicU32 = AtomicU32::new(DSP_DEFAULT_SAMPLE_RATE);

static NATIVE_PCM_BUS: DspBusProcessor = DspBusProcessor::new();
static BINAURAL_LOOPBACK_BUS: DspBusProcessor = DspBusProcessor::new();

fn refresh_global_atomics() {
    let _guard = GLOBAL_META_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let native_active = NATIVE_PCM_BUS.is_active();
    let binaural_active = BINAURAL_LOOPBACK_BUS.is_active();
    let total_latency = NATIVE_PCM_BUS
        .latency_frames()
        .saturating_add(BINAURAL_LOOPBACK_BUS.latency_frames());
    TOTAL_LATENCY_FRAMES.store(total_latency, Ordering::Release);
    CHAIN_ACTIVE.store(native_active || binaural_active, Ordering::Release);
    crate::plugins::clock_shm::set_extra_dsp_latency_sec(total_latency_sec());
}

#[inline]
fn record_global_sample_rate(sample_rate: u32) {
    if sample_rate >= MIN_SAMPLE_RATE && LAST_SAMPLE_RATE_HZ.load(Ordering::Relaxed) != sample_rate
    {
        LAST_SAMPLE_RATE_HZ.store(sample_rate, Ordering::Relaxed);
    }
}

/// Target bus selector for [`DspHost`].
///
/// To avoid double-processing when both `native_player` and `binaural_dsp` are active,
/// install a chain only on the single intended bus (default [`Self::NativePcm`] when
/// binaural loopback is inactive).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DspBusTarget {
    #[default]
    NativePcm,
    BinauralLoopback,
    Both,
}

/// Fast-path atomic check indicating whether either DSP bus has an active chain.
#[inline]
pub fn is_chain_active() -> bool {
    CHAIN_ACTIVE.load(Ordering::Acquire)
}

/// Returns the aggregated latency in frames across all active DSP buses.
#[inline]
pub fn total_latency_frames() -> u32 {
    TOTAL_LATENCY_FRAMES.load(Ordering::Acquire)
}

/// Returns the aggregated latency in seconds across all active DSP buses, computed
/// against the most recently observed audio sample rate (default `48_000 Hz`).
#[inline]
pub fn total_latency_sec() -> f64 {
    let frames = TOTAL_LATENCY_FRAMES.load(Ordering::Acquire);
    if frames == 0 {
        return 0.0;
    }
    let sr = LAST_SAMPLE_RATE_HZ.load(Ordering::Acquire).max(1);
    (frames as f64) / (sr as f64)
}

/// Returns the most recently observed output sample rate in Hz (default `48_000`).
#[inline]
pub fn last_sample_rate_hz() -> u32 {
    LAST_SAMPLE_RATE_HZ.load(Ordering::Acquire)
}

/// Processes interleaved `f32` PCM on the `native_player` WASAPI render bus.
#[inline]
pub fn process_native_pcm(samples: &mut [f32], sample_rate: u32, channels: usize) {
    if !NATIVE_PCM_BUS.is_active() {
        return;
    }
    record_global_sample_rate(sample_rate);
    NATIVE_PCM_BUS.process_interleaved_f32(samples, sample_rate, channels);
}

/// Processes interleaved `f32` PCM on the `binaural_dsp` loopback bus.
#[inline]
pub fn process_binaural_pcm(samples: &mut [f32], sample_rate: u32, channels: usize) {
    if !BINAURAL_LOOPBACK_BUS.is_active() {
        return;
    }
    record_global_sample_rate(sample_rate);
    BINAURAL_LOOPBACK_BUS.process_interleaved_f32(samples, sample_rate, channels);
}

/// Control-plane facade for managing the global in-process DSP buses.
pub struct DspHost;

impl DspHost {
    /// Installs `nodes` on a single bus (`NativePcm` or `BinauralLoopback`).
    ///
    /// For `DspBusTarget::Both` with a non-empty chain, use
    /// [`install_chain_with`](Self::install_chain_with) so each bus receives independent
    /// node instances (native `.clap` instances cannot be shared across concurrent threads).
    pub fn install_chain(
        target: DspBusTarget,
        nodes: Vec<Box<dyn RealtimeDspNode>>,
    ) -> Result<(), String> {
        if nodes.is_empty() {
            Self::clear_chain(target);
            return Ok(());
        }
        if safe_mode_policy().bypass_native_dsp {
            Self::clear_chain(target);
            return Err("native DSP plugins are bypassed in Safe Mode".to_string());
        }
        match target {
            DspBusTarget::NativePcm => {
                NATIVE_PCM_BUS.install_chain(nodes);
            }
            DspBusTarget::BinauralLoopback => {
                BINAURAL_LOOPBACK_BUS.install_chain(nodes);
            }
            DspBusTarget::Both => {
                return Err(
                    "use DspHost::install_chain_with for DspBusTarget::Both so each bus owns independent node instances"
                        .to_string(),
                );
            }
        }
        refresh_global_atomics();
        Ok(())
    }

    /// Builds and installs independent DSP node chains for `target` (including `Both`).
    pub fn install_chain_with<F>(target: DspBusTarget, mut build: F) -> Result<(), String>
    where
        F: FnMut(DspBusTarget) -> Result<Vec<Box<dyn RealtimeDspNode>>, String>,
    {
        if safe_mode_policy().bypass_native_dsp {
            Self::clear_chain(target);
            return Err("native DSP plugins are bypassed in Safe Mode".to_string());
        }
        match target {
            DspBusTarget::NativePcm => {
                let nodes = build(DspBusTarget::NativePcm)?;
                NATIVE_PCM_BUS.install_chain(nodes);
            }
            DspBusTarget::BinauralLoopback => {
                let nodes = build(DspBusTarget::BinauralLoopback)?;
                BINAURAL_LOOPBACK_BUS.install_chain(nodes);
            }
            DspBusTarget::Both => {
                let native_nodes = build(DspBusTarget::NativePcm)?;
                let binaural_nodes = build(DspBusTarget::BinauralLoopback)?;
                NATIVE_PCM_BUS.install_chain(native_nodes);
                BINAURAL_LOOPBACK_BUS.install_chain(binaural_nodes);
            }
        }
        refresh_global_atomics();
        Ok(())
    }

    /// Clears the chain(s) configured on `target`.
    pub fn clear_chain(target: DspBusTarget) {
        match target {
            DspBusTarget::NativePcm => NATIVE_PCM_BUS.clear_chain(),
            DspBusTarget::BinauralLoopback => BINAURAL_LOOPBACK_BUS.clear_chain(),
            DspBusTarget::Both => {
                NATIVE_PCM_BUS.clear_chain();
                BINAURAL_LOOPBACK_BUS.clear_chain();
            }
        }
        refresh_global_atomics();
    }

    /// Enqueues a lock-free parameter update to `target`.
    ///
    /// For `DspBusTarget::Both`, returns `true` only if both queues accepted the update.
    pub fn enqueue_param(target: DspBusTarget, update: DspParamUpdate) -> bool {
        match target {
            DspBusTarget::NativePcm => NATIVE_PCM_BUS.enqueue_param(update),
            DspBusTarget::BinauralLoopback => BINAURAL_LOOPBACK_BUS.enqueue_param(update),
            DspBusTarget::Both => {
                let a = NATIVE_PCM_BUS.enqueue_param(update);
                let b = BINAURAL_LOOPBACK_BUS.enqueue_param(update);
                a && b
            }
        }
    }

    /// Drops retired chains from both global buses on the calling control thread.
    pub fn reclaim_retired() -> usize {
        NATIVE_PCM_BUS.reclaim_retired() + BINAURAL_LOOPBACK_BUS.reclaim_retired()
    }

    #[inline]
    pub fn is_chain_active() -> bool {
        is_chain_active()
    }

    #[inline]
    pub fn is_bus_active(target: DspBusTarget) -> bool {
        match target {
            DspBusTarget::NativePcm => NATIVE_PCM_BUS.is_active(),
            DspBusTarget::BinauralLoopback => BINAURAL_LOOPBACK_BUS.is_active(),
            DspBusTarget::Both => NATIVE_PCM_BUS.is_active() && BINAURAL_LOOPBACK_BUS.is_active(),
        }
    }

    #[inline]
    pub fn total_latency_frames() -> u32 {
        total_latency_frames()
    }

    #[inline]
    pub fn bus_latency_frames(target: DspBusTarget) -> u32 {
        match target {
            DspBusTarget::NativePcm => NATIVE_PCM_BUS.latency_frames(),
            DspBusTarget::BinauralLoopback => BINAURAL_LOOPBACK_BUS.latency_frames(),
            DspBusTarget::Both => total_latency_frames(),
        }
    }

    #[inline]
    pub fn total_latency_sec() -> f64 {
        total_latency_sec()
    }

    /// Immediately disables all active DSP chains when the process-wide
    /// [`crate::plugins::safe_mode_policy`] has `bypass_native_dsp == true`.
    ///
    /// Returns `true` if chains were bypassed/cleared due to Safe Mode.
    pub fn apply_safe_mode() -> bool {
        Self::apply_safe_mode_policy(&safe_mode_policy())
    }

    /// Applies an explicit [`SafeModePolicy`] (e.g., returned by
    /// [`crate::plugins::BootCrashGuard::record_startup_and_evaluate`]), clearing all
    /// chains immediately when `policy.bypass_native_dsp` is `true`.
    pub fn apply_safe_mode_policy(policy: &SafeModePolicy) -> bool {
        if policy.bypass_native_dsp {
            Self::clear_chain(DspBusTarget::Both);
            true
        } else {
            false
        }
    }

    /// Checks whether `plugin_id` has been explicitly trusted by the user in `registry`.
    pub fn is_plugin_trusted(registry: &PluginRegistry, plugin_id: &str) -> bool {
        registry.is_trusted(plugin_id)
    }
}

// ---------------------------------------------------------------------------
// 3. Built-in AutoEQ Parametric EQ Preset Loader & Processor
// ---------------------------------------------------------------------------

/// Supported EqualizerAPO / AutoEQ parametric biquad filter topologies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoEqFilterKind {
    #[default]
    Peaking,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
}

/// Single parametric EQ band definition.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutoEqBand {
    pub enabled: bool,
    pub kind: AutoEqFilterKind,
    pub freq_hz: f32,
    pub gain_db: f32,
    pub q: f32,
}

impl Default for AutoEqBand {
    fn default() -> Self {
        Self {
            enabled: false,
            kind: AutoEqFilterKind::Peaking,
            freq_hz: 1000.0,
            gain_db: 0.0,
            q: AUTOEQ_DEFAULT_Q,
        }
    }
}

/// Parsed EqualizerAPO / `jaakkopasanen/AutoEq` `ParametricEQ.txt` preset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutoEqPreset {
    pub name: String,
    pub preamp_db: f32,
    pub bands: Vec<AutoEqBand>,
}

fn parse_eq_f32(raw: &str, label: &str, line_no: usize) -> Result<f32, String> {
    let cleaned = raw.trim().replace(',', ".");
    let val: f32 = cleaned
        .parse()
        .map_err(|_| format!("line {line_no}: invalid {label} value '{raw}'"))?;
    if !val.is_finite() {
        return Err(format!("line {line_no}: non-finite {label} value '{raw}'"));
    }
    Ok(val)
}

fn parse_filter_kind(raw: &str) -> Option<AutoEqFilterKind> {
    match raw.to_ascii_uppercase().as_str() {
        "PK" | "PEQ" => Some(AutoEqFilterKind::Peaking),
        "LSC" | "LS" => Some(AutoEqFilterKind::LowShelf),
        "HSC" | "HS" => Some(AutoEqFilterKind::HighShelf),
        "LP" | "LPQ" => Some(AutoEqFilterKind::LowPass),
        "HP" | "HPQ" => Some(AutoEqFilterKind::HighPass),
        _ => None,
    }
}

impl AutoEqPreset {
    /// Parses standard EqualizerAPO / AutoEQ `ParametricEQ.txt` content.
    ///
    /// Supports case-insensitive `Preamp: <dB> dB` and
    /// `Filter N: ON|OFF PK|PEQ|LSC|HSC|LS|HS|LP|HP Fc <Hz> Hz Gain <dB> dB Q <q>`,
    /// `#` and `;` comments, and comma decimal separators. `OFF` bands are skipped
    /// cleanly, `q` is clamped to `>= 0.05`, `preamp_db` is clamped to `-24..=12`, and
    /// active bands are capped at [`MAX_AUTOEQ_BANDS`].
    pub fn parse_text(name: &str, text: &str) -> Result<Self, String> {
        let stripped = text.trim_start_matches('\u{feff}');
        let mut preamp_db: f32 = 0.0;
        let mut bands: Vec<AutoEqBand> = Vec::new();
        let mut saw_directive = false;

        for (idx, raw_line) in stripped.lines().enumerate() {
            let line_no = idx + 1;
            let without_comment = match raw_line.find(['#', ';']) {
                Some(pos) => &raw_line[..pos],
                None => raw_line,
            };
            let line = without_comment.trim();
            if line.is_empty() {
                continue;
            }

            let Some((key_raw, val_raw)) = line.split_once(':') else {
                return Err(format!("line {line_no}: unrecognized AutoEQ line '{line}'"));
            };
            let key = key_raw.trim();
            let val = val_raw.trim();

            if key.eq_ignore_ascii_case("preamp") {
                let mut tokens = val.split_whitespace();
                let num_tok = tokens
                    .next()
                    .ok_or_else(|| format!("line {line_no}: missing Preamp value"))?;
                let parsed = parse_eq_f32(num_tok, "Preamp", line_no)?;
                preamp_db = parsed.clamp(AUTOEQ_PREAMP_MIN_DB, AUTOEQ_PREAMP_MAX_DB);
                saw_directive = true;
                continue;
            }

            let key_lower = key.to_ascii_lowercase();
            let is_filter = key_lower == "filter"
                || key_lower
                    .strip_prefix("filter")
                    .is_some_and(|rest| {
                        let r = rest.trim();
                        !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit())
                    });
            if !is_filter {
                return Err(format!("line {line_no}: unsupported directive '{key}'"));
            }

            let tokens: Vec<&str> = val.split_whitespace().collect();
            if tokens.is_empty() {
                return Err(format!("line {line_no}: empty Filter directive"));
            }
            if tokens[0].eq_ignore_ascii_case("off") {
                saw_directive = true;
                continue;
            }
            if !tokens[0].eq_ignore_ascii_case("on") {
                return Err(format!(
                    "line {line_no}: expected ON or OFF in Filter directive, got '{}'",
                    tokens[0]
                ));
            }
            if tokens.len() < 2 {
                return Err(format!("line {line_no}: missing filter type after ON"));
            }
            let kind = parse_filter_kind(tokens[1]).ok_or_else(|| {
                format!("line {line_no}: unsupported filter type '{}'", tokens[1])
            })?;

            let mut freq_hz: Option<f32> = None;
            let mut gain_db: Option<f32> = None;
            let mut q_val: Option<f32> = None;
            let mut i = 2usize;
            while i < tokens.len() {
                match tokens[i].to_ascii_lowercase().as_str() {
                    "fc" => {
                        let raw_num = tokens.get(i + 1).ok_or_else(|| {
                            format!("line {line_no}: missing frequency after Fc")
                        })?;
                        let hz = parse_eq_f32(raw_num, "Fc", line_no)?;
                        if hz <= 0.0 {
                            return Err(format!("line {line_no}: Fc must be positive"));
                        }
                        freq_hz = Some(hz);
                        i += 2;
                        if tokens
                            .get(i)
                            .is_some_and(|u| u.eq_ignore_ascii_case("hz"))
                        {
                            i += 1;
                        }
                    }
                    "gain" => {
                        let raw_num = tokens
                            .get(i + 1)
                            .ok_or_else(|| format!("line {line_no}: missing gain after Gain"))?;
                        let db = parse_eq_f32(raw_num, "Gain", line_no)?;
                        gain_db = Some(db.clamp(AUTOEQ_BAND_GAIN_MIN_DB, AUTOEQ_BAND_GAIN_MAX_DB));
                        i += 2;
                        if tokens
                            .get(i)
                            .is_some_and(|u| u.eq_ignore_ascii_case("db"))
                        {
                            i += 1;
                        }
                    }
                    "q" => {
                        let raw_num = tokens
                            .get(i + 1)
                            .ok_or_else(|| format!("line {line_no}: missing Q after Q"))?;
                        let q = parse_eq_f32(raw_num, "Q", line_no)?;
                        q_val = Some(q.clamp(AUTOEQ_Q_MIN, AUTOEQ_Q_MAX));
                        i += 2;
                    }
                    other => {
                        return Err(format!(
                            "line {line_no}: unexpected token '{other}' in Filter directive"
                        ));
                    }
                }
            }

            let fc = freq_hz.ok_or_else(|| format!("line {line_no}: missing Fc parameter"))?;
            let gain = match (kind, gain_db) {
                (AutoEqFilterKind::LowPass | AutoEqFilterKind::HighPass, g) => g.unwrap_or(0.0),
                (_, Some(g)) => g,
                (_, None) => return Err(format!("line {line_no}: missing Gain parameter")),
            };
            let q = q_val.unwrap_or(AUTOEQ_DEFAULT_Q).clamp(AUTOEQ_Q_MIN, AUTOEQ_Q_MAX);

            saw_directive = true;
            if bands.len() < MAX_AUTOEQ_BANDS {
                bands.push(AutoEqBand {
                    enabled: true,
                    kind,
                    freq_hz: fc,
                    gain_db: gain,
                    q,
                });
            }
        }

        if !saw_directive {
            return Err("AutoEQ preset contains no Preamp or Filter directives".to_string());
        }

        let trimmed_name = name.trim();
        Ok(Self {
            name: if trimmed_name.is_empty() {
                "AutoEQ".to_string()
            } else {
                trimmed_name.to_string()
            },
            preamp_db,
            bands,
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct BiquadCoeffs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Default for BiquadCoeffs {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl BiquadCoeffs {
    const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// Computes normalized RBJ Audio EQ Cookbook biquad coefficients in `f64`.
    fn from_band(band: &AutoEqBand, sample_rate: u32) -> Self {
        let sr = sample_rate.max(MIN_SAMPLE_RATE) as f64;
        if !band.enabled
            || !band.freq_hz.is_finite()
            || !band.gain_db.is_finite()
            || !band.q.is_finite()
            || band.freq_hz <= 0.0
            || (band.freq_hz as f64) >= sr * 0.499
        {
            return Self::IDENTITY;
        }
        let fc = (band.freq_hz as f64).clamp(1.0, sr * 0.499);
        let q = (band.q as f64).clamp(AUTOEQ_Q_MIN as f64, AUTOEQ_Q_MAX as f64);
        let gain_db =
            (band.gain_db as f64).clamp(AUTOEQ_BAND_GAIN_MIN_DB as f64, AUTOEQ_BAND_GAIN_MAX_DB as f64);

        let w0 = 2.0 * PI * fc / sr;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);
        let a = 10.0_f64.powf(gain_db / 40.0);

        let (b0, b1, b2, a0, a1, a2) = match band.kind {
            AutoEqFilterKind::Peaking => (
                1.0 + alpha * a,
                -2.0 * cos_w0,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos_w0,
                1.0 - alpha / a,
            ),
            AutoEqFilterKind::LowShelf => {
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                    (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
                    (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
                )
            }
            AutoEqFilterKind::HighShelf => {
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                    (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
                    (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
                )
            }
            AutoEqFilterKind::LowPass => (
                (1.0 - cos_w0) * 0.5,
                1.0 - cos_w0,
                (1.0 - cos_w0) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
            AutoEqFilterKind::HighPass => (
                (1.0 + cos_w0) * 0.5,
                -(1.0 + cos_w0),
                (1.0 + cos_w0) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
        };

        if !a0.is_finite() || a0.abs() < 1e-12 {
            return Self::IDENTITY;
        }
        let inv_a0 = 1.0 / a0;
        let out = Self {
            b0: (b0 * inv_a0) as f32,
            b1: (b1 * inv_a0) as f32,
            b2: (b2 * inv_a0) as f32,
            a1: (a1 * inv_a0) as f32,
            a2: (a2 * inv_a0) as f32,
        };
        if out.b0.is_finite()
            && out.b1.is_finite()
            && out.b2.is_finite()
            && out.a1.is_finite()
            && out.a2.is_finite()
        {
            out
        } else {
            Self::IDENTITY
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct BiquadState {
    z1: f32,
    z2: f32,
}

impl BiquadState {
    #[inline]
    fn process(&mut self, x: f32, c: &BiquadCoeffs) -> f32 {
        let y = c.b0 * x + self.z1;
        let mut z1 = c.b1 * x - c.a1 * y + self.z2;
        let mut z2 = c.b2 * x - c.a2 * y;
        if z1.abs() < 1e-20 {
            z1 = 0.0;
        }
        if z2.abs() < 1e-20 {
            z2 = 0.0;
        }
        self.z1 = z1;
        self.z2 = z2;
        y
    }
}

#[inline]
fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

/// Zero-allocation RBJ Transposed Direct Form II parametric EQ node for [`AutoEqPreset`].
pub struct AutoEqNode {
    id: String,
    preamp_db: f32,
    current_preamp_linear: f32,
    target_preamp_linear: f32,
    preamp_ramp_step: f32,
    preamp_ramp_remaining: usize,
    band_count: usize,
    bands: [AutoEqBand; MAX_AUTOEQ_BANDS],
    coeffs: [BiquadCoeffs; MAX_AUTOEQ_BANDS],
    states: [[BiquadState; MAX_AUTOEQ_BANDS]; DSP_MAX_CHANNELS],
    sample_rate: u32,
    channels: u16,
}

impl AutoEqNode {
    /// Creates an [`AutoEqNode`] initialized for `48_000 Hz` stereo playback.
    pub fn new(preset: AutoEqPreset) -> Self {
        let id = format!("builtin.autoeq.{}", preset.name);
        Self::with_id(id, preset)
    }

    /// Creates an [`AutoEqNode`] with an explicit node identifier.
    pub fn with_id(id: impl Into<String>, preset: AutoEqPreset) -> Self {
        let preamp_db = if preset.preamp_db.is_finite() {
            preset
                .preamp_db
                .clamp(AUTOEQ_PREAMP_MIN_DB, AUTOEQ_PREAMP_MAX_DB)
        } else {
            0.0
        };
        let preamp_linear = db_to_linear(preamp_db);
        let mut bands = [AutoEqBand::default(); MAX_AUTOEQ_BANDS];
        let mut count = 0usize;
        for band in preset.bands.into_iter().take(MAX_AUTOEQ_BANDS) {
            if band.enabled {
                bands[count] = band;
                count += 1;
            }
        }
        let mut node = Self {
            id: id.into(),
            preamp_db,
            current_preamp_linear: preamp_linear,
            target_preamp_linear: preamp_linear,
            preamp_ramp_step: 0.0,
            preamp_ramp_remaining: 0,
            band_count: count,
            bands,
            coeffs: [BiquadCoeffs::IDENTITY; MAX_AUTOEQ_BANDS],
            states: [[BiquadState::default(); MAX_AUTOEQ_BANDS]; DSP_MAX_CHANNELS],
            sample_rate: DSP_DEFAULT_SAMPLE_RATE,
            channels: 2,
        };
        node.recompute_all_coeffs();
        node
    }

    /// Returns the number of active bands loaded into this node.
    #[inline]
    pub fn band_count(&self) -> usize {
        self.band_count
    }

    /// Returns the current target preamp gain in dB.
    #[inline]
    pub fn preamp_db(&self) -> f32 {
        self.preamp_db
    }

    #[inline]
    fn recompute_band(&mut self, idx: usize) {
        self.coeffs[idx] = BiquadCoeffs::from_band(&self.bands[idx], self.sample_rate);
    }

    #[inline]
    fn recompute_all_coeffs(&mut self) {
        for idx in 0..self.band_count {
            self.recompute_band(idx);
        }
    }
}

impl RealtimeDspNode for AutoEqNode {
    fn id(&self) -> &str {
        &self.id
    }

    fn prepare(&mut self, sample_rate: u32, channels: u16, _max_block_frames: usize) {
        self.sample_rate = sample_rate.max(MIN_SAMPLE_RATE);
        self.channels = (channels as usize).clamp(1, DSP_MAX_CHANNELS) as u16;
        self.recompute_all_coeffs();
        self.reset();
    }

    fn try_reprepare_realtime(&mut self, sample_rate: u32, channels: u16) -> bool {
        let new_sr = sample_rate.max(MIN_SAMPLE_RATE);
        let new_ch = (channels as usize).clamp(1, DSP_MAX_CHANNELS) as u16;
        let sr_changed = new_sr != self.sample_rate;
        self.sample_rate = new_sr;
        self.channels = new_ch;
        if sr_changed {
            self.recompute_all_coeffs();
        }
        true
    }

    fn process_interleaved_f32(&mut self, samples: &mut [f32], channels: usize) {
        if channels == 0 || channels > DSP_MAX_CHANNELS {
            return;
        }
        let frames = samples.len() / channels;
        if frames == 0 {
            return;
        }
        let band_count = self.band_count;
        for f in 0..frames {
            let gain = if self.preamp_ramp_remaining > 0 {
                self.preamp_ramp_remaining -= 1;
                if self.preamp_ramp_remaining == 0 {
                    self.current_preamp_linear = self.target_preamp_linear;
                } else {
                    self.current_preamp_linear += self.preamp_ramp_step;
                }
                self.current_preamp_linear
            } else {
                self.current_preamp_linear
            };

            let base = f * channels;
            for ch in 0..channels {
                let mut x = samples[base + ch] * gain;
                let ch_states = &mut self.states[ch];
                for b in 0..band_count {
                    x = ch_states[b].process(x, &self.coeffs[b]);
                }
                samples[base + ch] = x;
            }
        }
    }

    fn set_param(&mut self, param_id: u32, value: f64) {
        if !value.is_finite() {
            return;
        }
        if param_id == AUTOEQ_PARAM_PREAMP_DB {
            self.preamp_db = (value as f32).clamp(AUTOEQ_PREAMP_MIN_DB, AUTOEQ_PREAMP_MAX_DB);
            let target = db_to_linear(self.preamp_db);
            self.target_preamp_linear = target;
            self.preamp_ramp_step =
                (target - self.current_preamp_linear) / (AUTOEQ_PREAMP_RAMP_FRAMES as f32);
            self.preamp_ramp_remaining = AUTOEQ_PREAMP_RAMP_FRAMES;
        } else if param_id >= AUTOEQ_PARAM_BAND_GAIN_BASE {
            let idx = (param_id - AUTOEQ_PARAM_BAND_GAIN_BASE) as usize;
            if idx < self.band_count {
                self.bands[idx].gain_db =
                    (value as f32).clamp(AUTOEQ_BAND_GAIN_MIN_DB, AUTOEQ_BAND_GAIN_MAX_DB);
                self.recompute_band(idx);
            }
        }
    }

    fn latency_frames(&self) -> u32 {
        0
    }

    fn reset(&mut self) {
        for ch_states in &mut self.states {
            for st in ch_states.iter_mut() {
                *st = BiquadState::default();
            }
        }
        self.current_preamp_linear = self.target_preamp_linear;
        self.preamp_ramp_remaining = 0;
        self.preamp_ramp_step = 0.0;
    }
}

// ---------------------------------------------------------------------------
// 4. Standard CLAP 1.x (C-ABI) Definitions & Native Plugin Host
// ---------------------------------------------------------------------------

pub const CLAP_CORE_EVENT_SPACE_ID: u16 = 0;
pub const CLAP_EVENT_PARAM_VALUE: u16 = 5;

pub const CLAP_PROCESS_ERROR: i32 = 0;
pub const CLAP_PROCESS_CONTINUE: i32 = 1;
pub const CLAP_PROCESS_CONTINUE_IF_NOT_QUIET: i32 = 2;
pub const CLAP_PROCESS_TAIL: i32 = 3;
pub const CLAP_PROCESS_SLEEP: i32 = 4;

pub const CLAP_VERSION_HOST: clap_version_t = clap_version_t {
    major: 1,
    minor: 2,
    revision: 0,
};

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct clap_version_t {
    pub major: u32,
    pub minor: u32,
    pub revision: u32,
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_plugin_entry_t {
    pub clap_version: clap_version_t,
    pub init: Option<unsafe extern "C" fn(plugin_path: *const c_char) -> bool>,
    pub deinit: Option<unsafe extern "C" fn()>,
    pub get_factory:
        Option<unsafe extern "C" fn(factory_id: *const c_char) -> *const c_void>,
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_plugin_factory_t {
    pub get_plugin_count:
        Option<unsafe extern "C" fn(factory: *const clap_plugin_factory_t) -> u32>,
    pub get_plugin_descriptor: Option<
        unsafe extern "C" fn(
            factory: *const clap_plugin_factory_t,
            index: u32,
        ) -> *const clap_plugin_descriptor_t,
    >,
    pub create_plugin: Option<
        unsafe extern "C" fn(
            factory: *const clap_plugin_factory_t,
            host: *const clap_host_t,
            plugin_id: *const c_char,
        ) -> *const clap_plugin_t,
    >,
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_plugin_descriptor_t {
    pub clap_version: clap_version_t,
    pub id: *const c_char,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub manual_url: *const c_char,
    pub support_url: *const c_char,
    pub version: *const c_char,
    pub description: *const c_char,
    pub features: *const *const c_char,
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_host_t {
    pub clap_version: clap_version_t,
    pub host_data: *mut c_void,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub version: *const c_char,
    pub get_extension: Option<
        unsafe extern "C" fn(host: *const clap_host_t, extension_id: *const c_char) -> *const c_void,
    >,
    pub request_restart: Option<unsafe extern "C" fn(host: *const clap_host_t)>,
    pub request_process: Option<unsafe extern "C" fn(host: *const clap_host_t)>,
    pub request_callback: Option<unsafe extern "C" fn(host: *const clap_host_t)>,
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_audio_buffer_t {
    pub data32: *mut *mut f32,
    pub data64: *mut *mut f64,
    pub channel_count: u32,
    pub latency: u32,
    pub constant_mask: u64,
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct clap_event_header_t {
    pub size: u32,
    pub time: u32,
    pub space_id: u16,
    pub type_: u16,
    pub flags: u32,
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct clap_event_param_value_t {
    pub header: clap_event_header_t,
    pub param_id: u32,
    pub cookie: *mut c_void,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub value: f64,
}

// SAFETY: `cookie` is always set to `null_mut()` when queued by `ClapPluginNode`.
unsafe impl Send for clap_event_param_value_t {}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_input_events_t {
    pub ctx: *mut c_void,
    pub size: Option<unsafe extern "C" fn(list: *const clap_input_events_t) -> u32>,
    pub get: Option<
        unsafe extern "C" fn(
            list: *const clap_input_events_t,
            index: u32,
        ) -> *const clap_event_header_t,
    >,
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_output_events_t {
    pub ctx: *mut c_void,
    pub try_push: Option<
        unsafe extern "C" fn(
            list: *const clap_output_events_t,
            event: *const clap_event_header_t,
        ) -> bool,
    >,
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_process_t {
    pub steady_time: i64,
    pub frames_count: u32,
    pub transport: *const c_void,
    pub audio_inputs: *const clap_audio_buffer_t,
    pub audio_outputs: *mut clap_audio_buffer_t,
    pub audio_inputs_count: u32,
    pub audio_outputs_count: u32,
    pub in_events: *const clap_input_events_t,
    pub out_events: *const clap_output_events_t,
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_plugin_t {
    pub desc: *const clap_plugin_descriptor_t,
    pub plugin_data: *mut c_void,
    pub init: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t) -> bool>,
    pub destroy: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t)>,
    pub activate: Option<
        unsafe extern "C" fn(
            plugin: *const clap_plugin_t,
            sample_rate: f64,
            min_frames_count: u32,
            max_frames_count: u32,
        ) -> bool,
    >,
    pub deactivate: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t)>,
    pub start_processing: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t) -> bool>,
    pub stop_processing: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t)>,
    pub reset: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t)>,
    pub process: Option<
        unsafe extern "C" fn(plugin: *const clap_plugin_t, process: *const clap_process_t) -> i32,
    >,
    pub get_extension: Option<
        unsafe extern "C" fn(
            plugin: *const clap_plugin_t,
            id: *const c_char,
        ) -> *const c_void,
    >,
    pub on_main_thread: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t)>,
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_plugin_latency_t {
    pub get: Option<unsafe extern "C" fn(plugin: *const clap_plugin_t) -> u32>,
}

/// Options controlling native `.clap` dynamic library loading.
#[derive(Clone, Debug)]
pub struct ClapLoadOptions {
    pub plugin_id: String,
    pub path: PathBuf,
    pub plugin_index: u32,
    pub trusted: bool,
    pub safe_mode_override: Option<bool>,
}

impl ClapLoadOptions {
    /// Builds [`ClapLoadOptions`] with `trusted` resolved from [`PluginRegistry::is_trusted`].
    pub fn from_registry(
        registry: &PluginRegistry,
        plugin_id: impl Into<String>,
        path: PathBuf,
        plugin_index: u32,
    ) -> Self {
        let plugin_id = plugin_id.into();
        let trusted = registry.is_trusted(&plugin_id);
        Self {
            plugin_id,
            path,
            plugin_index,
            trusted,
            safe_mode_override: None,
        }
    }
}

#[cfg(target_os = "windows")]
mod clap_win32 {
    use super::*;
    use once_cell::sync::Lazy;
    use std::collections::HashMap;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_FLAGS,
    };

    const LOAD_WITH_ALTERED_SEARCH_PATH: LOAD_LIBRARY_FLAGS = LOAD_LIBRARY_FLAGS(0x0000_0008);
    const CLAP_FACTORY_ID: &[u8] = b"clap.plugin-factory\0";
    const CLAP_EXT_LATENCY: &[u8] = b"clap.latency\0";
    const HOST_NAME: &[u8] = b"AM-Light\0";
    const HOST_VENDOR: &[u8] = b"AM-Light\0";
    const HOST_URL: &[u8] = b"https://github.com/N20xDuli/AM-Light\0";
    const HOST_VERSION: &[u8] = concat!(env!("CARGO_PKG_VERSION"), "\0").as_bytes();

    static MODULE_ENTRY_REFS: Lazy<Mutex<HashMap<usize, usize>>> =
        Lazy::new(|| Mutex::new(HashMap::new()));

    unsafe extern "C" fn host_get_extension(
        _host: *const clap_host_t,
        _extension_id: *const c_char,
    ) -> *const c_void {
        null()
    }

    unsafe extern "C" fn host_request_restart(_host: *const clap_host_t) {}
    unsafe extern "C" fn host_request_process(_host: *const clap_host_t) {}
    unsafe extern "C" fn host_request_callback(_host: *const clap_host_t) {}

    struct InputEventSliceCtx {
        ptr: *const clap_event_param_value_t,
        len: u32,
    }

    unsafe extern "C" fn input_events_size(list: *const clap_input_events_t) -> u32 {
        if list.is_null() {
            return 0;
        }
        // SAFETY: `list` and its `ctx` are stack-allocated and live for the duration of `process`.
        let ctx = unsafe { (*list).ctx as *const InputEventSliceCtx };
        if ctx.is_null() {
            return 0;
        }
        unsafe { (*ctx).len }
    }

    unsafe extern "C" fn input_events_get(
        list: *const clap_input_events_t,
        index: u32,
    ) -> *const clap_event_header_t {
        if list.is_null() {
            return null();
        }
        // SAFETY: `list` and its `ctx` are valid for the duration of `process`.
        let ctx = unsafe { (*list).ctx as *const InputEventSliceCtx };
        if ctx.is_null() {
            return null();
        }
        let slice_ctx = unsafe { &*ctx };
        if index >= slice_ctx.len || slice_ctx.ptr.is_null() {
            return null();
        }
        // SAFETY: `index < slice_ctx.len` is in bounds of `pending_events`, and
        // `clap_event_param_value_t` is `#[repr(C)]` with `header` at offset 0.
        unsafe { slice_ctx.ptr.add(index as usize) as *const clap_event_header_t }
    }

    unsafe extern "C" fn output_events_try_push(
        _list: *const clap_output_events_t,
        _event: *const clap_event_header_t,
    ) -> bool {
        false
    }

    struct LoadedClapModule {
        hmod: HMODULE,
        entry: *const clap_plugin_entry_t,
        initialized: bool,
    }

    impl LoadedClapModule {
        fn load(path: &Path) -> Result<Self, String> {
            let abs_path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                std::env::current_dir()
                    .map_err(|e| format!("failed to resolve current directory: {e}"))?
                    .join(path)
            };
            let path_utf8 = abs_path
                .to_str()
                .ok_or_else(|| "native .clap path must be valid UTF-8".to_string())?;
            let path_cstr = CString::new(path_utf8)
                .map_err(|_| "native .clap path must not contain interior NUL bytes".to_string())?;
            let mut wide: Vec<u16> = abs_path.as_os_str().encode_wide().collect();
            if wide.contains(&0) {
                return Err("native .clap path must not contain NUL characters".to_string());
            }
            wide.push(0);

            // SAFETY: `wide` is a valid NUL-terminated UTF-16 path.
            let hmod = unsafe {
                LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_WITH_ALTERED_SEARCH_PATH)
            }
            .map_err(|e| format!("LoadLibraryExW failed for '{}': {e}", abs_path.display()))?;

            let mut module = Self {
                hmod,
                entry: null(),
                initialized: false,
            };

            // SAFETY: `hmod` is a valid loaded module handle and symbol name is NUL-terminated.
            let sym = unsafe { GetProcAddress(hmod, PCSTR(b"clap_entry\0".as_ptr())) }
                .ok_or_else(|| {
                    format!(
                        "native .clap '{}' does not export 'clap_entry'",
                        abs_path.display()
                    )
                })?;
            let entry_ptr = sym as *const () as *const clap_plugin_entry_t;
            if entry_ptr.is_null() {
                return Err("exported 'clap_entry' symbol is null".to_string());
            }

            // SAFETY: `entry_ptr` points to the plugin's exported `clap_plugin_entry_t`.
            let entry = unsafe { *entry_ptr };
            if entry.clap_version.major != 1 {
                return Err(format!(
                    "unsupported CLAP ABI version {}.{}.{} (expected 1.x)",
                    entry.clap_version.major,
                    entry.clap_version.minor,
                    entry.clap_version.revision
                ));
            }
            let init_fn = entry
                .init
                .ok_or_else(|| "CLAP entry is missing 'init' callback".to_string())?;

            module.entry = entry_ptr;

            {
                let mut refs = MODULE_ENTRY_REFS.lock().unwrap_or_else(|e| e.into_inner());
                let key = hmod.0 as usize;
                let count = refs.entry(key).or_insert(0);
                if *count == 0 {
                    // SAFETY: `path_cstr` is NUL-terminated and live during `init`.
                    let ok = unsafe { init_fn(path_cstr.as_ptr()) };
                    if !ok {
                        refs.remove(&key);
                        return Err(format!(
                            "CLAP entry.init() returned false for '{}'",
                            abs_path.display()
                        ));
                    }
                }
                *count += 1;
                module.initialized = true;
            }

            Ok(module)
        }
    }

    impl Drop for LoadedClapModule {
        fn drop(&mut self) {
            if self.initialized {
                let mut refs = MODULE_ENTRY_REFS.lock().unwrap_or_else(|e| e.into_inner());
                let key = self.hmod.0 as usize;
                let should_deinit = match refs.get_mut(&key) {
                    Some(count) if *count > 1 => {
                        *count -= 1;
                        false
                    }
                    Some(_) => {
                        refs.remove(&key);
                        true
                    }
                    None => false,
                };
                drop(refs);
                if should_deinit && !self.entry.is_null() {
                    // SAFETY: Last live host handle referencing this CLAP entry; every plugin
                    // instance from this handle has already been destroyed.
                    if let Some(deinit_fn) = unsafe { (*self.entry).deinit } {
                        unsafe { deinit_fn() };
                    }
                }
                self.initialized = false;
            }
            if !self.hmod.is_invalid() {
                // SAFETY: Matches the successful `LoadLibraryExW` call in `load`.
                let _ = unsafe { FreeLibrary(self.hmod) };
                self.hmod = HMODULE::default();
            }
        }
    }

    fn read_optional_cstr(ptr: *const c_char) -> String {
        if ptr.is_null() {
            return String::new();
        }
        // SAFETY: Descriptor pointers in CLAP are static NUL-terminated C strings.
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }

    fn query_plugin_latency(plugin: *const clap_plugin_t) -> u32 {
        if plugin.is_null() {
            return 0;
        }
        // SAFETY: `plugin` is an initialized CLAP plugin instance.
        let Some(get_ext) = (unsafe { (*plugin).get_extension }) else {
            return 0;
        };
        let ext_ptr = unsafe { get_ext(plugin, CLAP_EXT_LATENCY.as_ptr() as *const c_char) }
            as *const clap_plugin_latency_t;
        if ext_ptr.is_null() {
            return 0;
        }
        // SAFETY: `ext_ptr` is the plugin's `clap_plugin_latency_t` vtable.
        match unsafe { (*ext_ptr).get } {
            Some(get_fn) => unsafe { get_fn(plugin) },
            None => 0,
        }
    }

    /// Hosted native CLAP 1.x audio effect plugin implementing [`RealtimeDspNode`].
    pub struct ClapPluginNode {
        id: String,
        descriptor_id: String,
        descriptor_name: String,
        // Drop order is enforced explicitly in `Drop::drop`:
        // stop_processing -> deactivate -> destroy -> free host -> module (deinit + FreeLibrary).
        plugin: *const clap_plugin_t,
        host: *mut clap_host_t,
        module: Option<LoadedClapModule>,
        activated: bool,
        processing: bool,
        prepared_sample_rate: u32,
        prepared_channels: usize,
        prepared_max_block: usize,
        latency_frames: u32,
        steady_time: i64,
        in_buffers: Vec<Vec<f32>>,
        out_buffers: Vec<Vec<f32>>,
        in_ptrs: Vec<*mut f32>,
        out_ptrs: Vec<*mut f32>,
        pending_events: Vec<clap_event_param_value_t>,
    }

    // SAFETY: CLAP plugin instances may be moved between the control thread (lifecycle)
    // and a single audio render thread (`process`) provided no concurrent access occurs.
    unsafe impl Send for ClapPluginNode {}

    impl ClapPluginNode {
        /// Loads a native `.clap` binary after enforcing Safe Mode and explicit trust gates.
        pub fn load(opts: &ClapLoadOptions) -> Result<Self, String> {
            let safe_mode = opts
                .safe_mode_override
                .unwrap_or_else(|| safe_mode_policy().bypass_native_dsp);
            if safe_mode {
                return Err("native DSP plugins are bypassed in Safe Mode".to_string());
            }
            if !opts.trusted {
                return Err(
                    "native .clap plugin requires explicit user trust confirmation".to_string(),
                );
            }
            let has_clap_ext = opts
                .path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("clap"));
            if !has_clap_ext {
                return Err(format!(
                    "native DSP plugin path must end with '.clap': {}",
                    opts.path.display()
                ));
            }
            if !opts.path.is_file() {
                return Err(format!(
                    "native .clap plugin file not found: {}",
                    opts.path.display()
                ));
            }

            let module = LoadedClapModule::load(&opts.path)?;
            // SAFETY: `module.entry` was validated non-null in `LoadedClapModule::load`.
            let get_factory = unsafe { (*module.entry).get_factory }
                .ok_or_else(|| "CLAP entry is missing 'get_factory' callback".to_string())?;
            let factory_ptr =
                unsafe { get_factory(CLAP_FACTORY_ID.as_ptr() as *const c_char) }
                    as *const clap_plugin_factory_t;
            if factory_ptr.is_null() {
                return Err("CLAP plugin does not provide 'clap.plugin-factory'".to_string());
            }

            // SAFETY: `factory_ptr` was returned by `get_factory` for `clap.plugin-factory`.
            let factory = unsafe { *factory_ptr };
            let get_count = factory
                .get_plugin_count
                .ok_or_else(|| "CLAP factory missing 'get_plugin_count'".to_string())?;
            let get_desc = factory
                .get_plugin_descriptor
                .ok_or_else(|| "CLAP factory missing 'get_plugin_descriptor'".to_string())?;
            let create_plugin = factory
                .create_plugin
                .ok_or_else(|| "CLAP factory missing 'create_plugin'".to_string())?;

            let count = unsafe { get_count(factory_ptr) };
            if opts.plugin_index >= count {
                return Err(format!(
                    "CLAP plugin index {} out of range (count = {count})",
                    opts.plugin_index
                ));
            }
            let desc_ptr = unsafe { get_desc(factory_ptr, opts.plugin_index) };
            if desc_ptr.is_null() {
                return Err(format!(
                    "CLAP factory returned null descriptor for index {}",
                    opts.plugin_index
                ));
            }
            // SAFETY: `desc_ptr` is non-null and valid for the lifetime of the factory.
            let desc_id_ptr = unsafe { (*desc_ptr).id };
            if desc_id_ptr.is_null() {
                return Err("CLAP plugin descriptor has null 'id'".to_string());
            }
            let descriptor_id = read_optional_cstr(desc_id_ptr);
            let descriptor_name = read_optional_cstr(unsafe { (*desc_ptr).name });

            let host_box = Box::new(clap_host_t {
                clap_version: CLAP_VERSION_HOST,
                host_data: null_mut(),
                name: HOST_NAME.as_ptr() as *const c_char,
                vendor: HOST_VENDOR.as_ptr() as *const c_char,
                url: HOST_URL.as_ptr() as *const c_char,
                version: HOST_VERSION.as_ptr() as *const c_char,
                get_extension: Some(host_get_extension),
                request_restart: Some(host_request_restart),
                request_process: Some(host_request_process),
                request_callback: Some(host_request_callback),
            });
            let host_ptr = Box::into_raw(host_box);

            // SAFETY: `host_ptr` stays heap-pinned until after `plugin.destroy`.
            let plugin_ptr = unsafe { create_plugin(factory_ptr, host_ptr, desc_id_ptr) };
            if plugin_ptr.is_null() {
                // SAFETY: Plugin creation failed; reclaim `host_ptr`.
                drop(unsafe { Box::from_raw(host_ptr) });
                return Err(format!(
                    "CLAP factory failed to create plugin '{descriptor_id}'"
                ));
            }

            let init_ok = match unsafe { (*plugin_ptr).init } {
                Some(init_fn) => unsafe { init_fn(plugin_ptr) },
                None => false,
            };
            if !init_ok {
                if let Some(destroy_fn) = unsafe { (*plugin_ptr).destroy } {
                    unsafe { destroy_fn(plugin_ptr) };
                }
                // SAFETY: `plugin.destroy` has completed.
                drop(unsafe { Box::from_raw(host_ptr) });
                return Err(format!("CLAP plugin '{descriptor_id}' init() failed"));
            }

            let latency_frames = query_plugin_latency(plugin_ptr);
            let id = if opts.plugin_id.trim().is_empty() {
                descriptor_id.clone()
            } else {
                opts.plugin_id.clone()
            };

            Ok(Self {
                id,
                descriptor_id,
                descriptor_name,
                plugin: plugin_ptr,
                host: host_ptr,
                module: Some(module),
                activated: false,
                processing: false,
                prepared_sample_rate: 0,
                prepared_channels: 0,
                prepared_max_block: 0,
                latency_frames,
                steady_time: 0,
                in_buffers: Vec::new(),
                out_buffers: Vec::new(),
                in_ptrs: Vec::new(),
                out_ptrs: Vec::new(),
                pending_events: Vec::with_capacity(CLAP_MAX_PENDING_EVENTS),
            })
        }

        /// Returns the plugin identifier reported by `clap_plugin_descriptor_t.id`.
        pub fn descriptor_id(&self) -> &str {
            &self.descriptor_id
        }

        /// Returns the display name reported by `clap_plugin_descriptor_t.name`.
        pub fn descriptor_name(&self) -> &str {
            &self.descriptor_name
        }

        fn deactivate_if_needed(&mut self) {
            if self.plugin.is_null() {
                self.processing = false;
                self.activated = false;
                return;
            }
            if self.processing {
                if let Some(stop_fn) = unsafe { (*self.plugin).stop_processing } {
                    unsafe { stop_fn(self.plugin) };
                }
                self.processing = false;
            }
            if self.activated {
                if let Some(deact_fn) = unsafe { (*self.plugin).deactivate } {
                    unsafe { deact_fn(self.plugin) };
                }
                self.activated = false;
            }
        }
    }

    impl RealtimeDspNode for ClapPluginNode {
        fn id(&self) -> &str {
            &self.id
        }

        fn prepare(&mut self, sample_rate: u32, channels: u16, max_block_frames: usize) {
            self.deactivate_if_needed();

            let sr = sample_rate.max(MIN_SAMPLE_RATE);
            let ch = (channels as usize).clamp(1, DSP_MAX_CHANNELS);
            let max_block = max_block_frames.clamp(1, DSP_MAX_BLOCK_FRAMES);

            // Pre-allocate all planar scratch buffers and pointer arrays strictly in `prepare`.
            self.in_buffers.clear();
            self.out_buffers.clear();
            self.in_buffers.reserve(ch);
            self.out_buffers.reserve(ch);
            for _ in 0..ch {
                self.in_buffers.push(vec![0.0_f32; max_block]);
                self.out_buffers.push(vec![0.0_f32; max_block]);
            }
            self.in_ptrs.clear();
            self.out_ptrs.clear();
            self.in_ptrs.reserve(ch);
            self.out_ptrs.reserve(ch);
            for c in 0..ch {
                self.in_ptrs.push(self.in_buffers[c].as_mut_ptr());
                self.out_ptrs.push(self.out_buffers[c].as_mut_ptr());
            }
            if self.pending_events.capacity() < CLAP_MAX_PENDING_EVENTS {
                let extra = CLAP_MAX_PENDING_EVENTS - self.pending_events.len();
                self.pending_events.reserve(extra);
            }

            let activated = match unsafe { (*self.plugin).activate } {
                Some(act_fn) => unsafe { act_fn(self.plugin, sr as f64, 1, max_block as u32) },
                None => false,
            };
            if !activated {
                self.prepared_sample_rate = 0;
                self.prepared_channels = 0;
                self.prepared_max_block = 0;
                return;
            }
            self.activated = true;
            self.latency_frames = query_plugin_latency(self.plugin);

            let started = match unsafe { (*self.plugin).start_processing } {
                Some(start_fn) => unsafe { start_fn(self.plugin) },
                None => true,
            };
            if !started {
                self.deactivate_if_needed();
                self.prepared_sample_rate = 0;
                self.prepared_channels = 0;
                self.prepared_max_block = 0;
                return;
            }
            self.processing = true;
            self.prepared_sample_rate = sr;
            self.prepared_channels = ch;
            self.prepared_max_block = max_block;
        }

        fn process_interleaved_f32(&mut self, samples: &mut [f32], channels: usize) {
            if !self.processing
                || !self.activated
                || channels == 0
                || channels != self.prepared_channels
                || self.prepared_max_block == 0
                || self.plugin.is_null()
            {
                return;
            }
            let Some(process_fn) = (unsafe { (*self.plugin).process }) else {
                return;
            };
            let total_frames = samples.len() / channels;
            if total_frames == 0 {
                return;
            }

            let mut frame_offset = 0usize;
            while frame_offset < total_frames {
                let chunk_frames = (total_frames - frame_offset).min(self.prepared_max_block);

                // Deinterleave input and clear output scratch buffers (zero allocations).
                for c in 0..channels {
                    let in_ch = &mut self.in_buffers[c][..chunk_frames];
                    let out_ch = &mut self.out_buffers[c][..chunk_frames];
                    for f in 0..chunk_frames {
                        in_ch[f] = samples[(frame_offset + f) * channels + c];
                        out_ch[f] = 0.0;
                    }
                    self.in_ptrs[c] = self.in_buffers[c].as_mut_ptr();
                    self.out_ptrs[c] = self.out_buffers[c].as_mut_ptr();
                }

                let in_audio = clap_audio_buffer_t {
                    data32: self.in_ptrs.as_mut_ptr(),
                    data64: null_mut(),
                    channel_count: channels as u32,
                    latency: 0,
                    constant_mask: 0,
                };
                let mut out_audio = clap_audio_buffer_t {
                    data32: self.out_ptrs.as_mut_ptr(),
                    data64: null_mut(),
                    channel_count: channels as u32,
                    latency: 0,
                    constant_mask: 0,
                };

                let event_ctx = InputEventSliceCtx {
                    ptr: self.pending_events.as_ptr(),
                    len: self.pending_events.len() as u32,
                };
                let in_events = clap_input_events_t {
                    ctx: &event_ctx as *const InputEventSliceCtx as *mut c_void,
                    size: Some(input_events_size),
                    get: Some(input_events_get),
                };
                let out_events = clap_output_events_t {
                    ctx: null_mut(),
                    try_push: Some(output_events_try_push),
                };
                let clap_proc = clap_process_t {
                    steady_time: self.steady_time,
                    frames_count: chunk_frames as u32,
                    transport: null(),
                    audio_inputs: &in_audio,
                    audio_outputs: &mut out_audio,
                    audio_inputs_count: 1,
                    audio_outputs_count: 1,
                    in_events: &in_events,
                    out_events: &out_events,
                };

                // SAFETY: Plugin is activated and processing; all pointers in `clap_proc`
                // are valid for `chunk_frames <= prepared_max_block` and `channels`.
                let status = unsafe { process_fn(self.plugin, &clap_proc) };
                self.pending_events.clear();
                self.steady_time = self.steady_time.wrapping_add(chunk_frames as i64);

                if status != CLAP_PROCESS_ERROR {
                    for f in 0..chunk_frames {
                        let base = (frame_offset + f) * channels;
                        for c in 0..channels {
                            samples[base + c] = self.out_buffers[c][f];
                        }
                    }
                }
                frame_offset += chunk_frames;
            }
        }

        fn set_param(&mut self, param_id: u32, value: f64) {
            if !value.is_finite() {
                return;
            }
            // Strictly bounded by pre-allocated capacity — never reallocates on audio thread.
            if self.pending_events.len() < self.pending_events.capacity() {
                self.pending_events.push(clap_event_param_value_t {
                    header: clap_event_header_t {
                        size: std::mem::size_of::<clap_event_param_value_t>() as u32,
                        time: 0,
                        space_id: CLAP_CORE_EVENT_SPACE_ID,
                        type_: CLAP_EVENT_PARAM_VALUE,
                        flags: 0,
                    },
                    param_id,
                    cookie: null_mut(),
                    note_id: -1,
                    port_index: -1,
                    channel: -1,
                    key: -1,
                    value,
                });
            }
        }

        fn latency_frames(&self) -> u32 {
            self.latency_frames
        }

        fn reset(&mut self) {
            self.pending_events.clear();
            if self.activated && !self.plugin.is_null() {
                if let Some(reset_fn) = unsafe { (*self.plugin).reset } {
                    unsafe { reset_fn(self.plugin) };
                }
            }
        }
    }

    impl Drop for ClapPluginNode {
        fn drop(&mut self) {
            self.deactivate_if_needed();
            if !self.plugin.is_null() {
                if let Some(destroy_fn) = unsafe { (*self.plugin).destroy } {
                    unsafe { destroy_fn(self.plugin) };
                }
                self.plugin = null();
            }
            if !self.host.is_null() {
                // SAFETY: `plugin.destroy` has already returned; `host` was allocated via Box.
                drop(unsafe { Box::from_raw(self.host) });
                self.host = null_mut();
            }
            // Drop module last so `entry.deinit()` and `FreeLibrary` execute strictly after
            // `plugin.destroy` and host cleanup.
            let _ = self.module.take();
        }
    }
}

#[cfg(target_os = "windows")]
pub use clap_win32::ClapPluginNode;

#[cfg(not(target_os = "windows"))]
pub struct ClapPluginNode;

#[cfg(not(target_os = "windows"))]
impl ClapPluginNode {
    pub fn load(_opts: &ClapLoadOptions) -> Result<Self, String> {
        Err("native .clap loading is only supported on Windows".to_string())
    }
}

// ---------------------------------------------------------------------------
// 5. Unit & Real Compiled .clap Integration Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{
        safe_mode_policy, set_safe_mode_policy, BootCrashGuard, SafeModeReason,
        BOOT_CRASH_THRESHOLD,
    };
    use std::sync::Arc;
    use std::thread::{self, ThreadId};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempTestDir(PathBuf);

    impl TempTestDir {
        fn new(prefix: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(1);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "amlight_p5_dsp_{prefix}_{}_{nanos}_{seq}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("create temp test dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempTestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct ScopedSafeMode(SafeModePolicy);

    impl ScopedSafeMode {
        fn set(policy: SafeModePolicy) -> Self {
            let prev = safe_mode_policy();
            set_safe_mode_policy(policy);
            Self(prev)
        }
    }

    impl Drop for ScopedSafeMode {
        fn drop(&mut self) {
            set_safe_mode_policy(self.0.clone());
        }
    }

    struct DropTrackingNode {
        id: String,
        latency: u32,
        gain: f32,
        emit_bad: bool,
        dropped_on: Arc<Mutex<Option<ThreadId>>>,
        dropped_flag: Arc<AtomicBool>,
    }

    impl DropTrackingNode {
        fn new(id: &str, latency: u32) -> (Self, Arc<AtomicBool>, Arc<Mutex<Option<ThreadId>>>) {
            let flag = Arc::new(AtomicBool::new(false));
            let tid = Arc::new(Mutex::new(None));
            (
                Self {
                    id: id.to_string(),
                    latency,
                    gain: 1.0,
                    emit_bad: false,
                    dropped_on: Arc::clone(&tid),
                    dropped_flag: Arc::clone(&flag),
                },
                flag,
                tid,
            )
        }
    }

    impl RealtimeDspNode for DropTrackingNode {
        fn id(&self) -> &str {
            &self.id
        }

        fn prepare(&mut self, _sample_rate: u32, _channels: u16, _max_block_frames: usize) {}

        fn process_interleaved_f32(&mut self, samples: &mut [f32], _channels: usize) {
            if self.emit_bad {
                for (i, s) in samples.iter_mut().enumerate() {
                    *s = match i % 4 {
                        0 => f32::NAN,
                        1 => f32::INFINITY,
                        2 => 12.5,
                        _ => -9.25,
                    };
                }
            } else {
                for s in samples.iter_mut() {
                    *s *= self.gain;
                }
            }
        }

        fn set_param(&mut self, param_id: u32, value: f64) {
            if param_id == 7 {
                self.gain = value as f32;
            }
        }

        fn latency_frames(&self) -> u32 {
            self.latency
        }
    }

    impl Drop for DropTrackingNode {
        fn drop(&mut self) {
            *self.dropped_on.lock().unwrap() = Some(thread::current().id());
            self.dropped_flag.store(true, Ordering::Release);
        }
    }

    #[test]
    fn spsc_param_queue_fifo_full_wrap_and_concurrent() {
        let q = SpscParamQueue::new();
        assert!(q.is_empty());
        assert_eq!(q.len(), 0);
        assert_eq!(q.pop(), None);

        // Fill to exact capacity and verify rejection when full.
        for i in 0..SpscParamQueue::CAPACITY {
            let ok = q.push(DspParamUpdate {
                node_index: 0,
                param_id: i as u32,
                value: i as f64,
            });
            assert!(ok, "push {i} should succeed");
        }
        assert_eq!(q.len(), SpscParamQueue::CAPACITY);
        assert!(!q.push(DspParamUpdate {
            node_index: 0,
            param_id: 999,
            value: 1.0,
        }));

        // Verify strict FIFO drain.
        for i in 0..SpscParamQueue::CAPACITY {
            let item = q.pop().expect("queued item");
            assert_eq!(item.param_id, i as u32);
            assert_eq!(item.value, i as f64);
        }
        assert!(q.is_empty());

        // Single-threaded wrap-around across 10,000 items.
        for i in 0..10_000u32 {
            assert!(q.push(DspParamUpdate {
                node_index: (i % 4) as u16,
                param_id: i,
                value: f64::from(i) * 0.5,
            }));
            let got = q.pop().unwrap();
            assert_eq!(got.param_id, i);
            assert_eq!(got.node_index, (i % 4) as u16);
        }
        assert!(q.is_empty());

        // Concurrent SPSC producer/consumer threads across 20,000 items.
        let shared = Arc::new(SpscParamQueue::new());
        let prod_q = Arc::clone(&shared);
        const TOTAL: u32 = 20_000;
        let producer = thread::spawn(move || {
            for i in 0..TOTAL {
                let upd = DspParamUpdate {
                    node_index: 1,
                    param_id: i,
                    value: f64::from(i),
                };
                while !prod_q.push(upd) {
                    thread::yield_now();
                }
            }
        });
        let consumer = thread::spawn(move || {
            let mut expected = 0u32;
            while expected < TOTAL {
                if let Some(got) = shared.pop() {
                    assert_eq!(got.param_id, expected);
                    assert_eq!(got.value, f64::from(expected));
                    expected += 1;
                } else {
                    thread::yield_now();
                }
            }
        });
        producer.join().unwrap();
        consumer.join().unwrap();
    }

    #[test]
    fn autoeq_parse_text_handles_standard_features_and_rejects_garbage() {
        let text = "\u{feff}# HD650 AutoEQ
; generated comment
preamp: -6,2 dB
Filter 1: ON LSC Fc 105 Hz Gain 5,5 dB Q 0,71
Filter 2: ON PK Fc 200,5 Hz Gain -2.4 dB Q 1.25 # inline note
Filter 3: OFF PK Fc 1000 Hz Gain 12.0 dB Q 1.0
Filter 4: OFF None
Filter 5: on hsc fc 8500 hz gain 3.0 db q 0.01 ; tiny Q gets clamped
Filter 6: ON LP Fc 18000 Hz Q 0.707
Filter 7: ON HP Fc 20 Hz
";
        let preset = AutoEqPreset::parse_text("HD650", text).expect("valid preset");
        assert_eq!(preset.name, "HD650");
        assert!((preset.preamp_db - (-6.2)).abs() < 1e-5);
        assert_eq!(preset.bands.len(), 5);
        assert_eq!(preset.bands[0].kind, AutoEqFilterKind::LowShelf);
        assert!((preset.bands[0].gain_db - 5.5).abs() < 1e-5);
        assert_eq!(preset.bands[1].kind, AutoEqFilterKind::Peaking);
        assert!((preset.bands[1].freq_hz - 200.5).abs() < 1e-4);
        assert_eq!(preset.bands[2].kind, AutoEqFilterKind::HighShelf);
        assert!((preset.bands[2].q - AUTOEQ_Q_MIN).abs() < 1e-6);
        assert_eq!(preset.bands[3].kind, AutoEqFilterKind::LowPass);
        assert_eq!(preset.bands[4].kind, AutoEqFilterKind::HighPass);

        // Preamp clamping bounds.
        let clamped = AutoEqPreset::parse_text("Clamp", "Preamp: -99 dB").unwrap();
        assert_eq!(clamped.preamp_db, -24.0);
        let clamped_hi = AutoEqPreset::parse_text("ClampHi", "Preamp: +40 dB").unwrap();
        assert_eq!(clamped_hi.preamp_db, 12.0);

        // Empty, comments-only, garbage, and non-finite inputs fail cleanly.
        assert!(AutoEqPreset::parse_text("Empty", "").is_err());
        assert!(AutoEqPreset::parse_text("Comments", "# only\n; comments\n").is_err());
        assert!(AutoEqPreset::parse_text("Garbage", "not an autoeq file").is_err());
        assert!(AutoEqPreset::parse_text("BadNum", "Preamp: NaN dB").is_err());
        assert!(AutoEqPreset::parse_text("BadFilter", "Filter 1: ON PK Fc 0 Hz Gain 1 dB").is_err());
    }

    fn sine_rms(node: &mut AutoEqNode, freq_hz: f32, sample_rate: u32) -> f32 {
        node.reset();
        let total_frames = 4096usize;
        let settle_frames = 1024usize;
        let mut buf = vec![0.0_f32; total_frames * 2];
        for f in 0..total_frames {
            let v = (2.0 * std::f32::consts::PI * freq_hz * (f as f32) / (sample_rate as f32)).sin();
            buf[f * 2] = v;
            buf[f * 2 + 1] = v;
        }
        node.process_interleaved_f32(&mut buf, 2);
        assert!(buf.iter().all(|s| s.is_finite()));
        let mut sum_sq = 0.0_f64;
        for f in settle_frames..total_frames {
            let s = buf[f * 2] as f64;
            sum_sq += s * s;
        }
        (sum_sq / ((total_frames - settle_frames) as f64)).sqrt() as f32
    }

    #[test]
    fn autoeq_node_preamp_low_shelf_and_smooth_param_update() {
        let preset = AutoEqPreset::parse_text("PreampOnly", "Preamp: -6.0 dB").unwrap();
        let mut node = AutoEqNode::new(preset);
        assert_eq!(node.latency_frames(), 0);
        node.prepare(48_000, 2, 1024);

        let mut dc = [1.0_f32, -1.0, 0.5, -0.5, 1.0, 1.0, -0.25, 0.25];
        node.process_interleaved_f32(&mut dc, 2);
        let expected = 10.0_f32.powf(-6.0 / 20.0); // ~0.501187
        assert!((dc[0] - expected).abs() < 1e-4);
        assert!((dc[1] + expected).abs() < 1e-4);

        // Smooth preamp update via set_param(0, -12.0 dB) ramps monotonically without NaN.
        node.set_param(AUTOEQ_PARAM_PREAMP_DB, -12.0);
        let mut ramp = vec![1.0_f32; 256 * 2];
        node.process_interleaved_f32(&mut ramp, 2);
        assert!(ramp.iter().all(|s| s.is_finite()));
        for f in 1..256 {
            assert!(
                ramp[f * 2] <= ramp[(f - 1) * 2] + 1e-6,
                "preamp ramp should decrease monotonically"
            );
        }
        let target_12 = 10.0_f32.powf(-12.0 / 20.0); // ~0.251189
        assert!((ramp[255 * 2] - target_12).abs() < 1e-4);

        // Low-shelf boost increases 60 Hz energy well above 10 kHz energy.
        let bass = AutoEqPreset::parse_text(
            "Bass",
            "Preamp: 0 dB\nFilter 1: ON LSC Fc 150 Hz Gain 12.0 dB Q 0.707",
        )
        .unwrap();
        let mut bass_node = AutoEqNode::new(bass);
        bass_node.prepare(48_000, 2, 4096);
        let rms_60 = sine_rms(&mut bass_node, 60.0, 48_000);
        let rms_10k = sine_rms(&mut bass_node, 10_000.0, 48_000);
        assert!(
            rms_60 > rms_10k * 3.0,
            "expected strong 60 Hz boost: rms_60={rms_60}, rms_10k={rms_10k}"
        );
    }

    #[test]
    fn bus_processor_sanitizes_sums_latency_routes_params_and_retires_off_audio_thread() {
        let bus = Arc::new(DspBusProcessor::new());
        let control_tid = thread::current().id();

        let (mut bad_node, bad_dropped, _) = DropTrackingNode::new("bad", 32);
        bad_node.emit_bad = true;
        let (gain_node, gain_dropped, gain_tid) = DropTrackingNode::new("gain", 48);

        bus.install_chain(vec![Box::new(bad_node), Box::new(gain_node)]);
        assert!(bus.is_active());
        assert_eq!(bus.latency_frames(), 80);

        let mut samples = [0.25_f32, -0.25, 0.5, -0.5];
        bus.process_interleaved_f32(&mut samples, 48_000, 2);
        assert_eq!(samples, [0.0, 0.0, 4.0, -4.0]);

        // Replace with a clean gain node and verify old chain is retired on audio thread
        // without calling Drop during `process`, then dropped on the control thread.
        let (clean_node, _, _) = DropTrackingNode::new("clean", 16);
        bus.install_chain(vec![Box::new(clean_node)]);
        assert_eq!(bus.latency_frames(), 16);
        assert!(!bad_dropped.load(Ordering::Acquire));
        assert!(!gain_dropped.load(Ordering::Acquire));

        // Enqueue a param update for the new chain (node 0, param 7 -> gain 0.25).
        assert!(bus.enqueue_param(DspParamUpdate {
            node_index: 0,
            param_id: 7,
            value: 0.25,
        }));

        let bus_audio = Arc::clone(&bus);
        let bad_dropped_audio = Arc::clone(&bad_dropped);
        let gain_dropped_audio = Arc::clone(&gain_dropped);
        let audio_handle = thread::spawn(move || {
            let mut buf = [1.0_f32, -0.8, 0.4, -0.2];
            bus_audio.process_interleaved_f32(&mut buf, 48_000, 2);
            assert!(
                !bad_dropped_audio.load(Ordering::Acquire),
                "old chain must never be dropped on the audio thread"
            );
            assert!(
                !gain_dropped_audio.load(Ordering::Acquire),
                "old chain must never be dropped on the audio thread"
            );
            buf
        });
        let out = audio_handle.join().unwrap();
        assert!((out[0] - 0.25).abs() < 1e-6);
        assert!((out[1] + 0.20).abs() < 1e-6);
        assert!((out[2] - 0.10).abs() < 1e-6);
        assert!((out[3] + 0.05).abs() < 1e-6);

        assert_eq!(bus.retired_len(), 1);
        assert_eq!(bus.reclaim_retired(), 1);
        assert!(bad_dropped.load(Ordering::Acquire));
        assert!(gain_dropped.load(Ordering::Acquire));
        assert_eq!(*gain_tid.lock().unwrap(), Some(control_tid));
    }

    #[test]
    fn dsp_host_safe_mode_and_boot_crash_guard_bypass_chains() {
        let _guard = ScopedSafeMode::set(SafeModePolicy::inactive());
        DspHost::clear_chain(DspBusTarget::Both);
        assert!(!is_chain_active());
        assert_eq!(total_latency_frames(), 0);
        assert_eq!(total_latency_sec(), 0.0);

        let (n1, _, _) = DropTrackingNode::new("n1", 48);
        DspHost::install_chain(DspBusTarget::NativePcm, vec![Box::new(n1)]).unwrap();
        assert!(is_chain_active());
        assert_eq!(total_latency_frames(), 48);
        assert!((total_latency_sec() - (48.0 / 48_000.0)).abs() < 1e-9);

        // Simulate BootCrashGuard tripping after repeated unclean startups inside a temp dir.
        let tmp = TempTestDir::new("boot_guard");
        let boot_guard = BootCrashGuard::new(tmp.path().join("boot_guard.json"));
        let mut policy = SafeModePolicy::inactive();
        for i in 0..=BOOT_CRASH_THRESHOLD {
            policy = boot_guard.record_startup_and_evaluate_at(1_700_000_000_000 + u64::from(i) * 500, false);
        }
        assert!(policy.bypass_native_dsp);
        assert!(matches!(policy.reason, Some(SafeModeReason::BootCrashLoop { .. })));

        assert!(DspHost::apply_safe_mode_policy(&policy));
        assert!(!is_chain_active());
        assert_eq!(total_latency_frames(), 0);

        set_safe_mode_policy(SafeModePolicy::active_with(SafeModeReason::CliFlag));
        let (n2, _, _) = DropTrackingNode::new("n2", 12);
        assert!(DspHost::install_chain(DspBusTarget::NativePcm, vec![Box::new(n2)]).is_err());
        assert!(!is_chain_active());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn real_compiled_clap_cdylib_gates_audio_param_and_clean_unload() {
        let tmp = TempTestDir::new("mock_clap");
        let src_path = tmp.path().join("mock_gain.rs");
        let clap_path = tmp.path().join("mock_gain.clap");
        let init_marker = tmp.path().join("init_called.txt");

        let mock_src = r#"
use std::ffi::{c_char, c_void, CStr};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};

static GAIN_BITS: AtomicU64 = AtomicU64::new(0.5_f64.to_bits());

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapVersion {
    pub major: u32,
    pub minor: u32,
    pub revision: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapPluginEntry {
    pub clap_version: ClapVersion,
    pub init: unsafe extern "C" fn(*const c_char) -> bool,
    pub deinit: unsafe extern "C" fn(),
    pub get_factory: unsafe extern "C" fn(*const c_char) -> *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapPluginFactory {
    pub get_plugin_count: unsafe extern "C" fn(*const ClapPluginFactory) -> u32,
    pub get_plugin_descriptor:
        unsafe extern "C" fn(*const ClapPluginFactory, u32) -> *const ClapPluginDescriptor,
    pub create_plugin: unsafe extern "C" fn(
        *const ClapPluginFactory,
        *const c_void,
        *const c_char,
    ) -> *const ClapPlugin,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapPluginDescriptor {
    pub clap_version: ClapVersion,
    pub id: *const c_char,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub manual_url: *const c_char,
    pub support_url: *const c_char,
    pub version: *const c_char,
    pub description: *const c_char,
    pub features: *const *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapAudioBuffer {
    pub data32: *mut *mut f32,
    pub data64: *mut *mut f64,
    pub channel_count: u32,
    pub latency: u32,
    pub constant_mask: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapEventHeader {
    pub size: u32,
    pub time: u32,
    pub space_id: u16,
    pub type_: u16,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapEventParamValue {
    pub header: ClapEventHeader,
    pub param_id: u32,
    pub cookie: *mut c_void,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub value: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapInputEvents {
    pub ctx: *mut c_void,
    pub size: unsafe extern "C" fn(*const ClapInputEvents) -> u32,
    pub get: unsafe extern "C" fn(*const ClapInputEvents, u32) -> *const ClapEventHeader,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapProcess {
    pub steady_time: i64,
    pub frames_count: u32,
    pub transport: *const c_void,
    pub audio_inputs: *const ClapAudioBuffer,
    pub audio_outputs: *mut ClapAudioBuffer,
    pub audio_inputs_count: u32,
    pub audio_outputs_count: u32,
    pub in_events: *const ClapInputEvents,
    pub out_events: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapPlugin {
    pub desc: *const ClapPluginDescriptor,
    pub plugin_data: *mut c_void,
    pub init: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    pub destroy: unsafe extern "C" fn(*const ClapPlugin),
    pub activate: unsafe extern "C" fn(*const ClapPlugin, f64, u32, u32) -> bool,
    pub deactivate: unsafe extern "C" fn(*const ClapPlugin),
    pub start_processing: unsafe extern "C" fn(*const ClapPlugin) -> bool,
    pub stop_processing: unsafe extern "C" fn(*const ClapPlugin),
    pub reset: unsafe extern "C" fn(*const ClapPlugin),
    pub process: unsafe extern "C" fn(*const ClapPlugin, *const ClapProcess) -> i32,
    pub get_extension: unsafe extern "C" fn(*const ClapPlugin, *const c_char) -> *const c_void,
    pub on_main_thread: unsafe extern "C" fn(*const ClapPlugin),
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClapPluginLatency {
    pub get: unsafe extern "C" fn(*const ClapPlugin) -> u32,
}

#[repr(transparent)]
struct SyncPtr<T>(T);
unsafe impl<T> Sync for SyncPtr<T> {}

const VERSION: ClapVersion = ClapVersion { major: 1, minor: 2, revision: 0 };
const ID: &[u8] = b"test.amlight.mock_gain\0";
const NAME: &[u8] = b"Mock Gain\0";
const EMPTY: &[u8] = b"\0";
static FEATURES: SyncPtr<[*const c_char; 1]> = SyncPtr([null()]);

static DESCRIPTOR: SyncPtr<ClapPluginDescriptor> = SyncPtr(ClapPluginDescriptor {
    clap_version: VERSION,
    id: ID.as_ptr() as *const c_char,
    name: NAME.as_ptr() as *const c_char,
    vendor: EMPTY.as_ptr() as *const c_char,
    url: EMPTY.as_ptr() as *const c_char,
    manual_url: EMPTY.as_ptr() as *const c_char,
    support_url: EMPTY.as_ptr() as *const c_char,
    version: b"1.0.0\0".as_ptr() as *const c_char,
    description: EMPTY.as_ptr() as *const c_char,
    features: FEATURES.0.as_ptr(),
});

unsafe extern "C" fn latency_get(_plugin: *const ClapPlugin) -> u32 {
    64
}

static LATENCY_EXT: ClapPluginLatency = ClapPluginLatency { get: latency_get };

unsafe extern "C" fn plugin_init(_plugin: *const ClapPlugin) -> bool {
    GAIN_BITS.store(0.5_f64.to_bits(), Ordering::Release);
    true
}
unsafe extern "C" fn plugin_destroy(_plugin: *const ClapPlugin) {}
unsafe extern "C" fn plugin_activate(_plugin: *const ClapPlugin, _sr: f64, _min: u32, _max: u32) -> bool { true }
unsafe extern "C" fn plugin_deactivate(_plugin: *const ClapPlugin) {}
unsafe extern "C" fn plugin_start(_plugin: *const ClapPlugin) -> bool { true }
unsafe extern "C" fn plugin_stop(_plugin: *const ClapPlugin) {}
unsafe extern "C" fn plugin_reset(_plugin: *const ClapPlugin) {}
unsafe extern "C" fn plugin_on_main_thread(_plugin: *const ClapPlugin) {}

unsafe extern "C" fn plugin_get_extension(_plugin: *const ClapPlugin, id: *const c_char) -> *const c_void {
    if !id.is_null() && CStr::from_ptr(id).to_bytes() == b"clap.latency" {
        &LATENCY_EXT as *const ClapPluginLatency as *const c_void
    } else {
        null()
    }
}

unsafe extern "C" fn plugin_process(_plugin: *const ClapPlugin, proc: *const ClapProcess) -> i32 {
    let p = &*proc;
    if !p.in_events.is_null() {
        let evs = &*p.in_events;
        let count = (evs.size)(p.in_events);
        for i in 0..count {
            let hdr = (evs.get)(p.in_events, i);
            if !hdr.is_null() && (*hdr).space_id == 0 && (*hdr).type_ == 5 {
                let pv = &*(hdr as *const ClapEventParamValue);
                if pv.param_id == 1 {
                    GAIN_BITS.store(pv.value.to_bits(), Ordering::Release);
                }
            }
        }
    }
    let gain = f64::from_bits(GAIN_BITS.load(Ordering::Acquire)) as f32;
    if p.audio_inputs_count >= 1 && p.audio_outputs_count >= 1 {
        let in_buf = &*p.audio_inputs;
        let out_buf = &mut *p.audio_outputs;
        let ch = in_buf.channel_count.min(out_buf.channel_count) as usize;
        let frames = p.frames_count as usize;
        for c in 0..ch {
            let src = *in_buf.data32.add(c);
            let dst = *out_buf.data32.add(c);
            for f in 0..frames {
                *dst.add(f) = *src.add(f) * gain;
            }
        }
    }
    1 // CLAP_PROCESS_CONTINUE
}

static PLUGIN: SyncPtr<ClapPlugin> = SyncPtr(ClapPlugin {
    desc: &DESCRIPTOR.0 as *const ClapPluginDescriptor,
    plugin_data: null_mut(),
    init: plugin_init,
    destroy: plugin_destroy,
    activate: plugin_activate,
    deactivate: plugin_deactivate,
    start_processing: plugin_start,
    stop_processing: plugin_stop,
    reset: plugin_reset,
    process: plugin_process,
    get_extension: plugin_get_extension,
    on_main_thread: plugin_on_main_thread,
});

unsafe extern "C" fn factory_count(_f: *const ClapPluginFactory) -> u32 { 1 }
unsafe extern "C" fn factory_desc(_f: *const ClapPluginFactory, idx: u32) -> *const ClapPluginDescriptor {
    if idx == 0 { &DESCRIPTOR.0 } else { null() }
}
unsafe extern "C" fn factory_create(
    _f: *const ClapPluginFactory,
    _host: *const c_void,
    plugin_id: *const c_char,
) -> *const ClapPlugin {
    if !plugin_id.is_null() && CStr::from_ptr(plugin_id).to_bytes() == b"test.amlight.mock_gain" {
        &PLUGIN.0
    } else {
        null()
    }
}

static FACTORY: ClapPluginFactory = ClapPluginFactory {
    get_plugin_count: factory_count,
    get_plugin_descriptor: factory_desc,
    create_plugin: factory_create,
};

unsafe extern "C" fn entry_init(_path: *const c_char) -> bool {
    if let Some(marker) = std::env::var_os("AM_LIGHT_MOCK_CLAP_INIT_MARKER") {
        let _ = std::fs::write(marker, b"initialized");
    }
    true
}

unsafe extern "C" fn entry_deinit() {}

unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    if !factory_id.is_null() && CStr::from_ptr(factory_id).to_bytes() == b"clap.plugin-factory" {
        &FACTORY as *const ClapPluginFactory as *const c_void
    } else {
        null()
    }
}

#[no_mangle]
pub static clap_entry: ClapPluginEntry = ClapPluginEntry {
    clap_version: VERSION,
    init: entry_init,
    deinit: entry_deinit,
    get_factory: entry_get_factory,
};
"#;
        std::fs::write(&src_path, mock_src).expect("write mock_gain.rs");

        let output = std::process::Command::new("rustc")
            .arg("--edition")
            .arg("2021")
            .arg("--crate-type")
            .arg("cdylib")
            .arg(&src_path)
            .arg("-o")
            .arg(&clap_path)
            .output()
            .expect("invoke rustc to build mock_gain.clap");
        assert!(
            output.status.success(),
            "rustc failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(clap_path.is_file());

        // Set marker env var (tests run with `--test-threads=1`).
        std::env::set_var("AM_LIGHT_MOCK_CLAP_INIT_MARKER", &init_marker);
        struct ClearEnv;
        impl Drop for ClearEnv {
            fn drop(&mut self) {
                std::env::remove_var("AM_LIGHT_MOCK_CLAP_INIT_MARKER");
            }
        }
        let _clear_env = ClearEnv;

        // 1. Safe Mode rejects loading without calling `entry.init`.
        let err = ClapPluginNode::load(&ClapLoadOptions {
            plugin_id: "test.mock_gain".to_string(),
            path: clap_path.clone(),
            plugin_index: 0,
            trusted: true,
            safe_mode_override: Some(true),
        })
        .err()
        .expect("Safe Mode must reject .clap");
        assert!(err.contains("Safe Mode"));
        assert!(!init_marker.exists(), "entry.init must not run in Safe Mode");

        // 2. Untrusted plugin is rejected without calling `entry.init`.
        let err = ClapPluginNode::load(&ClapLoadOptions {
            plugin_id: "test.mock_gain".to_string(),
            path: clap_path.clone(),
            plugin_index: 0,
            trusted: false,
            safe_mode_override: Some(false),
        })
        .err()
        .expect("untrusted .clap must be rejected");
        assert!(err.contains("trust"));
        assert!(!init_marker.exists(), "entry.init must not run when untrusted");

        // 3. Trusted plugin loads, processes audio, updates gain via SPSC, and unloads cleanly.
        {
            let node = ClapPluginNode::load(&ClapLoadOptions {
                plugin_id: "test.mock_gain".to_string(),
                path: clap_path.clone(),
                plugin_index: 0,
                trusted: true,
                safe_mode_override: Some(false),
            })
            .expect("load trusted mock_gain.clap");
            assert!(init_marker.exists());
            assert_eq!(node.descriptor_id(), "test.amlight.mock_gain");
            assert_eq!(node.descriptor_name(), "Mock Gain");

            let bus = DspBusProcessor::new();
            bus.install_chain(vec![Box::new(node)]);
            assert_eq!(bus.latency_frames(), 64);

            let mut block1 = [1.0_f32, -0.5, 0.25, -1.0];
            bus.process_interleaved_f32(&mut block1, 48_000, 2);
            assert_eq!(block1, [0.5, -0.25, 0.125, -0.5]);

            assert!(bus.enqueue_param(DspParamUpdate {
                node_index: 0,
                param_id: 1,
                value: 0.25,
            }));
            let mut block2 = [1.0_f32, -0.5, 0.25, -1.0];
            bus.process_interleaved_f32(&mut block2, 48_000, 2);
            assert_eq!(block2, [0.25, -0.125, 0.0625, -0.25]);

            bus.clear_chain();
            assert!(!bus.is_active());
            assert_eq!(bus.latency_frames(), 0);
        }

        // Deleting the DLL on Windows succeeds strictly if FreeLibrary released the handle.
        std::fs::remove_file(&clap_path)
            .expect("delete mock_gain.clap proving FreeLibrary released DLL handle");
    }
}
