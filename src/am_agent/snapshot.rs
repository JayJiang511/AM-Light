use super::*;

pub(in crate::am_agent) static NEXT_MISMATCH_EVENT_ID: AtomicU64 = AtomicU64::new(1);
pub(in crate::am_agent) const RECENT_MISMATCH_RING_CAP: usize = 10;
pub(in crate::am_agent) const PENDING_MISMATCH_QUEUE_CAP: usize = 32;
pub(in crate::am_agent) const SKIP_NOOP_DETECT_DELAY: Duration = Duration::from_millis(1600);
pub(in crate::am_agent) const PLAY_TRACK_EXPECTATION_MAX_AGE: Duration = Duration::from_secs(12);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackMismatchEvent {
    pub id: u64,
    pub kind: String,              // "play_track_mismatch" | "skip_noop" | "command_error"
    pub timestamp_display: String, // local HH:MM:SS
    pub command_name: String,
    pub command_id: u32,
    pub expected_title: String,
    pub expected_adam_id: String,
    pub actual_title: String,
    pub actual_adam_id: String,
    pub err_code: i64,
    pub summary: String,
    pub detail: String,
    pub is_agent_outdated: bool,
}

#[derive(Clone, Debug)]
pub(in crate::am_agent) enum PendingPlaybackExpectation {
    PlayTrack {
        cmd_epoch: u64,
        command_id: u32,
        expected_adam_id: String,
        expected_requested_id: String,
        expected_library_item_id: Option<String>,
        expected_title: String,
        expected_artist: String,
        sent_params_summary: String,
        sent_at: Instant,
    },
    SkipTrack {
        cmd_epoch: u64,
        action: String, // "next" | "prev"
        command_id: u32,
        from_pqi: Option<u64>,
        from_adam_id: Option<String>,
        from_title: String,
        from_pos_sec: f64,
        has_adjacent_track: bool,
        expected_next_title: String,
        expected_next_adam_id: String,
        saw_backend_restart_pos: bool,
        sent_at: Instant,
    },
}

#[cfg(target_os = "windows")]
pub(in crate::am_agent) fn format_local_hms() -> String {
    unsafe {
        use windows::Win32::System::SystemInformation::GetLocalTime;
        let st = GetLocalTime();
        format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
    }
}

#[cfg(not(target_os = "windows"))]
pub(in crate::am_agent) fn format_local_hms() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() % 86_400)
        .unwrap_or(0);
    format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

pub(in crate::am_agent) fn find_adjacent_queue_track(
    queue: &[AgentTrackInput],
    cur_adam_id: Option<&str>,
    cur_req_id: Option<&str>,
    action: &str,
) -> Option<(String, String)> {
    if queue.len() < 2 {
        return None;
    }
    let idx = queue.iter().position(|t| {
        let eff = t.effective_adam_id_str();
        cur_adam_id.is_some_and(|a| !a.is_empty() && (eff == a || t.id.trim() == a))
            || cur_req_id.is_some_and(|r| !r.is_empty() && (t.id.trim() == r || eff == r))
    })?;
    let target = match action {
        "next" => queue.get(idx + 1)?,
        "prev" => idx.checked_sub(1).and_then(|i| queue.get(i))?,
        _ => return None,
    };
    Some((target.name.clone(), target.effective_adam_id()))
}

pub(in crate::am_agent) fn is_transient_playback_placeholder_title(title: &str) -> bool {
    let trimmed = title
        .trim()
        .trim_end_matches(|c: char| matches!(c, '…' | '.' | '。' | '·') || c.is_whitespace())
        .trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_lowercase();
    matches!(
        lower.as_str(),
        "正在连接"
            | "正在連線"
            | "正在加载"
            | "正在载入"
            | "加载中"
            | "載入中"
            | "连接中"
            | "連線中"
            | "缓冲中"
            | "緩衝中"
            | "准备中"
            | "準備中"
            | "connecting"
            | "loading"
            | "buffering"
            | "preparing"
            | "接続中"
            | "読み込み中"
            | "読込中"
            | "연결 중"
            | "로딩 중"
            | "불러오는 중"
            | "verbinden"
            | "laden"
            | "connexion"
            | "chargement"
            | "conectando"
            | "cargando"
    )
}

/// Returns `true` when `id` is Apple's synthetic ephemeral in-memory streaming DBID (`0x1`),
/// which `AMPLibraryAgent` attaches to intermediate connecting/buffering descriptors before
/// catalog `storeAdamID` and track metadata settle.
#[inline]
pub(in crate::am_agent) fn is_transient_placeholder_dbid(id: &str) -> bool {
    let trimmed = id.trim();
    trimmed.starts_with("DBID:0x0000000000000001-") || trimmed.starts_with("DBID:0x1-")
}

pub(in crate::am_agent) struct MismatchLogRecord {
    pub(in crate::am_agent) event: PlaybackMismatchEvent,
    pub(in crate::am_agent) report: crate::amp_compat::AmpCompatReport,
    pub(in crate::am_agent) sent_params_summary: String,
    pub(in crate::am_agent) actual_pqi: Option<u64>,
}

pub(in crate::am_agent) fn log_playback_mismatch(rec: &MismatchLogRecord) {
    let pkg = rec
        .report
        .package_version
        .map(|v| v.to_string())
        .unwrap_or_else(|| "none".to_string());
    let agent_ver = rec
        .report
        .agent_file_version
        .map(|v| v.to_string())
        .unwrap_or_else(|| "none".to_string());
    let ev = &rec.event;
    crate::logger::warn(
        "playback_mismatch",
        &format!(
            "id={} kind={} am_light=v{} | am_pkg={} agent_file={} outdated={} | profile={} source={} live_verified={} cmds=[{}] | cmd={}({}) err={} params=[{}] | expected=(title='{}' id='{}') actual=(title='{}' id='{}' pqi={:?}) | summary='{}' | detail='{}'",
            ev.id,
            ev.kind,
            env!("CARGO_PKG_VERSION"),
            pkg,
            agent_ver,
            ev.is_agent_outdated,
            rec.report.profile_id.as_str(),
            rec.report.resolution_source.as_str(),
            rec.report.live_verified,
            rec.report.core_cmd_summary(),
            ev.command_name,
            ev.command_id,
            ev.err_code,
            rec.sent_params_summary,
            ev.expected_title,
            ev.expected_adam_id,
            ev.actual_title,
            ev.actual_adam_id,
            rec.actual_pqi,
            ev.summary,
            ev.detail,
        ),
    );
}

#[derive(Clone, Debug)]
pub(in crate::am_agent) struct SharedSnapshot {
    pub(in crate::am_agent) connected: bool,
    pub(in crate::am_agent) agent_pid: Option<u32>,
    pub(in crate::am_agent) client_id: u32,
    pub(in crate::am_agent) state_code: i32,
    pub(in crate::am_agent) active: bool,
    pub(in crate::am_agent) status: String,
    pub(in crate::am_agent) adam_id: Option<String>,
    pub(in crate::am_agent) requested_track_id: Option<String>,
    pub(in crate::am_agent) requested_library_item_id: Option<String>,
    pub(in crate::am_agent) pqi_id: Option<u64>,
    pub(in crate::am_agent) transition_from_pqi: Option<u64>,
    pub(in crate::am_agent) cmd_in_flight: bool,
    pub(in crate::am_agent) pending_play_tracks: bool,
    pub(in crate::am_agent) cmd_epoch: u64,
    pub(in crate::am_agent) resolved_epoch: u64,
    /// Monotonic `cmd_epoch` whose primary playback item has actually settled in `AMPLibraryAgent`
    /// with a real non-outgoing `pqi_id` and non-placeholder metadata (past `"正在连接…"` / DBID=1).
    pub(in crate::am_agent) settled_play_epoch: u64,
    pub(in crate::am_agent) desired_playing: bool,
    pub(in crate::am_agent) audio_onset_watch_epoch: u64,
    pub(in crate::am_agent) play_btn_shows_pause: bool,
    pub(in crate::am_agent) seeking_in_flight: u32,
    pub(in crate::am_agent) current_descriptor: Option<PlistValue>,
    pub(in crate::am_agent) title: String,
    pub(in crate::am_agent) artist: String,
    pub(in crate::am_agent) album: String,
    pub(in crate::am_agent) duration_sec: f64,
    pub(in crate::am_agent) anchor_pos_sec: f64,
    pub(in crate::am_agent) anchor_instant: Option<Instant>,
    pub(in crate::am_agent) track_started_at: Option<Instant>,
    pub(in crate::am_agent) awaiting_audio_onset: bool,
    pub(in crate::am_agent) onset_playing_confirmed_at: Option<Instant>,
    pub(in crate::am_agent) scrubber_indeterminate: bool,
    pub(in crate::am_agent) can_be_positioned: bool,
    pub(in crate::am_agent) pending_reload_seek: Option<f64>,
    pub(in crate::am_agent) optimistic_seek_target: Option<(f64, Instant)>,
    pub(in crate::am_agent) optimistic_pause_until: Option<Instant>,
    pub(in crate::am_agent) post_resume_resync_until: Option<Instant>,
    pub(in crate::am_agent) artwork_url: Option<String>,
    pub(in crate::am_agent) audio_quality: Option<String>,
    pub(in crate::am_agent) live_agent_sample_rate: Option<u32>,
    pub(in crate::am_agent) live_agent_bit_depth: Option<u16>,
    pub(in crate::am_agent) live_agent_format: Option<String>,
    pub(in crate::am_agent) volume: f64,
    pub(in crate::am_agent) prefs: AudioPrefs,
    pub(in crate::am_agent) stream_specs: Option<crate::audio_viz::StreamAudioSpecs>,
    pub(in crate::am_agent) track_cache: BoundedLruMap<CachedTrackMeta>,
    pub(in crate::am_agent) track_traits_cache: BoundedLruMap<Vec<String>>,
    pub(in crate::am_agent) hls_cache: BoundedLruMap<String>,
    pub(in crate::am_agent) agent_lyrics_cache: BoundedLruMap<(String, bool)>,
    pub(in crate::am_agent) queue_tracks: Vec<AgentTrackInput>,
    pub(in crate::am_agent) compat_report: Option<crate::amp_compat::AmpCompatReport>,
    pub(in crate::am_agent) pending_expectation: Option<PendingPlaybackExpectation>,
    pub(in crate::am_agent) pending_mismatches: VecDeque<PlaybackMismatchEvent>,
    pub(in crate::am_agent) recent_mismatches: VecDeque<PlaybackMismatchEvent>,
}

impl Default for SharedSnapshot {
    fn default() -> Self {
        Self {
            connected: false,
            agent_pid: None,
            client_id: 0,
            state_code: 0,
            active: false,
            status: "Stopped".to_string(),
            adam_id: None,
            requested_track_id: None,
            requested_library_item_id: None,
            pqi_id: None,
            transition_from_pqi: None,
            cmd_in_flight: false,
            pending_play_tracks: false,
            cmd_epoch: 0,
            resolved_epoch: 0,
            settled_play_epoch: 0,
            desired_playing: false,
            audio_onset_watch_epoch: 0,
            play_btn_shows_pause: false,
            seeking_in_flight: 0,
            current_descriptor: None,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            duration_sec: 0.0,
            anchor_pos_sec: 0.0,
            anchor_instant: None,
            track_started_at: None,
            awaiting_audio_onset: false,
            onset_playing_confirmed_at: None,
            scrubber_indeterminate: false,
            can_be_positioned: false,
            pending_reload_seek: None,
            optimistic_seek_target: None,
            optimistic_pause_until: None,
            post_resume_resync_until: None,
            artwork_url: None,
            audio_quality: None,
            live_agent_sample_rate: None,
            live_agent_bit_depth: None,
            live_agent_format: None,
            volume: 0.75,
            prefs: AudioPrefs::default(),
            stream_specs: None,
            track_cache: BoundedLruMap::new(TRACK_META_CACHE_MAX_ENTRIES),
            track_traits_cache: BoundedLruMap::new(TRACK_TRAITS_CACHE_MAX_ENTRIES),
            hls_cache: BoundedLruMap::new(HLS_MANIFEST_CACHE_MAX_ENTRIES),
            agent_lyrics_cache: BoundedLruMap::new(AGENT_LYRICS_CACHE_MAX_ENTRIES),
            queue_tracks: Vec::new(),
            compat_report: None,
            pending_expectation: None,
            pending_mismatches: VecDeque::new(),
            recent_mismatches: VecDeque::new(),
        }
    }
}

pub(in crate::am_agent) fn format_specs_badge(sp: &crate::audio_viz::StreamAudioSpecs) -> String {
    let khz = (sp.sample_rate_hz as f64) / 1000.0;
    let sr_str = if (khz.fract()).abs() < 0.01 {
        format!("{:.0}kHz", khz)
    } else {
        format!("{:.1}kHz", khz)
    };
    if sp.codec.eq_ignore_ascii_case("ALAC") {
        let bd = sp.bit_depth.unwrap_or(24);
        if sp.hires_catalog_trait && sp.sample_rate_hz <= 48_000 {
            format!("Hi-Res ALAC {bd}-bit/最高192kHz")
        } else if sp.available_variants.is_empty() {
            format!("ALAC {bd}-bit / {sr_str}")
        } else {
            format!("ALAC {bd}-bit/{sr_str} • {} kbps", sp.bitrate_kbps)
        }
    } else if sp.tier_label.contains("全景声") {
        format!("Dolby Atmos • {} kbps", sp.bitrate_kbps)
    } else {
        format!("{} {sr_str} • {} kbps", sp.codec_label, sp.bitrate_kbps)
    }
}

impl SharedSnapshot {
    pub(in crate::am_agent) fn current_position_sec(&self) -> f64 {
        let mut pos = self.anchor_pos_sec;
        // Never advance playhead while FairPlay / HLS ALAC stream is still buffering (`awaiting_audio_onset`
        // or `scrubber_indeterminate`). When onset locks, `anchor_instant` is reset cleanly to `Instant::now()`
        // so there is ZERO teleport jump regardless of whether buffering took 0.3s or 4.5s!
        if self.status == "Playing" && !self.awaiting_audio_onset && !self.scrubber_indeterminate {
            if let Some(t0) = self.anchor_instant {
                pos += t0.elapsed().as_secs_f64();
            }
        }
        if self.duration_sec > 0.0 && pos > self.duration_sec {
            pos = self.duration_sec;
        }
        pos.max(0.0)
    }

    pub(in crate::am_agent) fn cache_lyrics_bounded(&mut self, aid: String, lyrics_body: String, is_ttml: bool) {
        if aid.is_empty() || lyrics_body.trim().is_empty() {
            return;
        }
        self.agent_lyrics_cache.insert(aid, (lyrics_body, is_ttml));
    }

    pub(in crate::am_agent) fn recompute_current_stream_specs(&mut self) {
        let aid_opt = self.adam_id.as_deref();
        let base_specs = aid_opt
            .and_then(|aid| self.hls_cache.get(aid))
            .and_then(|m3u8| {
                let spatial_ready = crate::audio_viz::is_default_endpoint_spatial_ready();
                crate::audio_viz::parse_enhanced_hls_variants_with_endpoint(
                    m3u8,
                    self.prefs.lossless_enabled,
                    self.prefs.streaming_audio_quality,
                    self.prefs.dolby_atmos_setting,
                    spatial_ready,
                )
            });
        let has_hires_trait = aid_opt
            .and_then(|aid| self.track_traits_cache.get(aid))
            .is_some_and(|tr| tr.iter().any(|t| t == "hi-res-lossless"))
            || self
                .audio_quality
                .as_deref()
                .is_some_and(|q| q.contains("Hi-Res"));
        self.stream_specs = crate::audio_viz::enrich_stream_specs_with_live_and_traits(
            base_specs,
            self.live_agent_sample_rate,
            self.live_agent_bit_depth,
            self.live_agent_format.as_deref(),
            has_hires_trait,
            self.prefs.lossless_enabled,
            self.prefs.streaming_audio_quality,
            self.prefs.dolby_atmos_setting,
        );
    }

    pub(in crate::am_agent) fn to_smtc_state(&self) -> SmtcState {
        let dynamic_badge = self
            .stream_specs
            .as_ref()
            .map(format_specs_badge)
            .or_else(|| self.audio_quality.clone())
            .or_else(|| self.active.then(|| "Apple Music 音频流".to_string()));

        let position_is_calibrated = !self.awaiting_audio_onset
            && !self.scrubber_indeterminate
            && (self.status != "Playing" || self.anchor_instant.is_some());
        let state = SmtcState {
            active: self.active,
            app_id: "AMPLibraryAgent".to_string(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            status: self.status.clone(),
            position_sec: self.current_position_sec(),
            duration_sec: self.duration_sec,
            thumbnail_base64: None,
            artwork_url: self.artwork_url.clone(),
            backend_mode: if self.active || self.connected {
                "agent".to_string()
            } else {
                String::new()
            },
            audio_quality: dynamic_badge,
            volume: Some(self.volume),
            agent_pid: self.agent_pid,
            adam_id: self.adam_id.clone(),
            stream_specs: self.stream_specs.clone(),
            sampled_at: if self.status == "Playing" && !position_is_calibrated {
                None
            } else {
                Some(Instant::now())
            },
            timeline_updated_univ: 0,
            position_is_calibrated,
        };
        if state.active {
            crate::plugins::clock_shm::publish_live_anchor(true, state.status == "Playing" && position_is_calibrated, state.status == "Paused", state.position_sec, state.duration_sec, 0.0, self.resolved_epoch);
            crate::plugins::companion_gateway::publish_playback_if_running(&state.title, &state.artist, &state.album, state.status == "Playing" && position_is_calibrated, state.status == "Paused", state.position_sec, state.duration_sec, &state.backend_mode);
        }
        state
    }

    pub(in crate::am_agent) fn compat_report_snapshot(&self) -> crate::amp_compat::AmpCompatReport {
        self.compat_report.clone().unwrap_or_default()
    }

    pub(in crate::am_agent) fn push_mismatch_event(&mut self, event: PlaybackMismatchEvent) {
        while self.pending_mismatches.len() >= PENDING_MISMATCH_QUEUE_CAP {
            self.pending_mismatches.pop_front();
        }
        self.pending_mismatches.push_back(event.clone());
        while self.recent_mismatches.len() >= RECENT_MISMATCH_RING_CAP {
            self.recent_mismatches.pop_front();
        }
        self.recent_mismatches.push_back(event);
    }

    pub(in crate::am_agent) fn record_command_error_mismatch(
        &mut self,
        command_name: &str,
        command_id: u32,
        err_code: i64,
        expected_title: String,
        expected_adam_id: String,
        sent_params_summary: String,
    ) -> MismatchLogRecord {
        let report = self.compat_report_snapshot();
        let actual_title = self.title.clone();
        let actual_adam_id = self.adam_id.clone().unwrap_or_default();
        let summary = format!("播放指令 {command_name} ({command_id}) 返回错误码 err={err_code}");
        let detail = format!(
            "指令={}({}) · 错误码={} · 参数={} · 版本={} · 方案={}/{}",
            command_name,
            command_id,
            err_code,
            sent_params_summary,
            report.version_display(),
            report.profile_id.as_str(),
            report.resolution_source.as_str(),
        );
        let event = PlaybackMismatchEvent {
            id: NEXT_MISMATCH_EVENT_ID.fetch_add(1, Ordering::AcqRel),
            kind: "command_error".to_string(),
            timestamp_display: format_local_hms(),
            command_name: command_name.to_string(),
            command_id,
            expected_title,
            expected_adam_id,
            actual_title,
            actual_adam_id,
            err_code,
            summary,
            detail,
            is_agent_outdated: report.is_outdated,
        };
        self.push_mismatch_event(event.clone());
        MismatchLogRecord {
            event,
            report,
            sent_params_summary,
            actual_pqi: self.pqi_id,
        }
    }

    pub(in crate::am_agent) fn is_primary_play_settled_for_epoch(&self, epoch: u64) -> bool {
        epoch > 0
            && self.active
            && self.status != "Stopped"
            && self.cmd_epoch == epoch
            && self.resolved_epoch >= epoch
            && self.settled_play_epoch >= epoch
            && !self.pending_play_tracks
            && self.transition_from_pqi.is_none()
            && self.pqi_id.is_some()
            && !is_transient_playback_placeholder_title(&self.title)
    }

    pub(in crate::am_agent) fn is_playback_settled_for_queue_next(&self) -> bool {
        if !self.active
            || self.status == "Stopped"
            || self.pending_play_tracks
            || self.transition_from_pqi.is_some()
            || self.pqi_id.is_none()
            || is_transient_playback_placeholder_title(&self.title)
        {
            return false;
        }
        if self.cmd_epoch > 0 {
            self.is_primary_play_settled_for_epoch(self.cmd_epoch)
        } else {
            // Externally-started AMPLibraryAgent session (no PlayTracks epoch issued by AM-Light yet):
            // already settled once `GetPlayQueueState` populated a real `pqi_id` and non-placeholder title.
            !self.title.trim().is_empty() && self.settled_play_epoch >= 1
        }
    }

    pub(in crate::am_agent) fn expects_transient_dbid1(&self) -> bool {
        self.requested_library_item_id
            .as_deref()
            .is_some_and(is_transient_placeholder_dbid)
            || matches!(
                self.pending_expectation.as_ref(),
                Some(PendingPlaybackExpectation::PlayTrack {
                    expected_library_item_id: Some(ref el),
                    ..
                }) if is_transient_placeholder_dbid(el)
            )
    }

    /// Returns `true` when incoming playback metadata lacks a settled track identity and looks
    /// like a transient connecting/loading/buffering placeholder (e.g. `AMPLibraryAgent`'s
    /// intermediate `line1 = "正在连接…"` callback, with or without a synthetic
    /// `DBID:0x0000000000000001-...` `libraryItemID`).
    pub(in crate::am_agent) fn is_unsettled_placeholder_metadata(
        &self,
        actual_adam_id: Option<&str>,
        actual_title: Option<&str>,
        actual_artist: Option<&str>,
    ) -> bool {
        let act_title = actual_title.map(str::trim).filter(|s| !s.is_empty());
        // Known connecting/loading/buffering placeholder titles ALWAYS defer regardless of
        // whether `actual_adam_id` carries a synthetic `DBID:0x0000000000000001-...` or any ID.
        if act_title.is_some_and(is_transient_playback_placeholder_title) {
            return true;
        }
        let act_aid = actual_adam_id.map(str::trim).filter(|s| !s.is_empty());
        let expected_is_dbid1 = self.expects_transient_dbid1();
        if act_aid.is_some_and(is_transient_placeholder_dbid) && !expected_is_dbid1 {
            return true;
        }
        if act_aid.is_some() {
            return false;
        }
        let act_artist = actual_artist.map(str::trim).filter(|s| !s.is_empty());
        act_title.is_none()
            || (act_artist.is_none()
                && (self.scrubber_indeterminate
                    || self.awaiting_audio_onset
                    || !self.can_be_positioned
                    || self.duration_sec <= 0.0))
    }

    /// Evaluates whether a newly settled playback item matches the pending `PlayTracks` command.
    /// Returns `Some(MismatchLogRecord)` ONLY when track identity truly disagrees (excluding
    /// exact ID match, authoritative `cloudUniversalLibraryID`/`libraryItemID` match, library
    /// `i.*` -> catalog alias, storefront remap, and normalized title match).
    #[allow(dead_code)]
    pub(in crate::am_agent) fn evaluate_settled_play_track(
        &mut self,
        actual_adam_id: Option<&str>,
        actual_title: Option<&str>,
        actual_artist: Option<&str>,
        actual_pqi: Option<u64>,
        source_tag: &str,
    ) -> Option<MismatchLogRecord> {
        self.evaluate_settled_play_track_with_identities(
            actual_adam_id,
            None,
            None,
            actual_title,
            actual_artist,
            actual_pqi,
            source_tag,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::am_agent) fn evaluate_settled_play_track_with_identities(
        &mut self,
        actual_adam_id: Option<&str>,
        actual_cloud_id: Option<&str>,
        actual_library_item_id: Option<&str>,
        actual_title: Option<&str>,
        actual_artist: Option<&str>,
        actual_pqi: Option<u64>,
        source_tag: &str,
    ) -> Option<MismatchLogRecord> {
        let (is_matching_play_exp, expected_is_dbid1) = match self.pending_expectation.as_ref() {
            Some(PendingPlaybackExpectation::PlayTrack {
                cmd_epoch,
                expected_library_item_id,
                ..
            }) => {
                if *cmd_epoch != self.cmd_epoch {
                    self.pending_expectation = None;
                    return None;
                }
                (
                    true,
                    expected_library_item_id
                        .as_deref()
                        .is_some_and(is_transient_placeholder_dbid),
                )
            }
            _ => (false, false),
        };
        if !is_matching_play_exp {
            return None;
        }

        let act_aid = actual_adam_id.map(str::trim).filter(|s| !s.is_empty());
        let act_cid = actual_cloud_id.map(str::trim).filter(|s| !s.is_empty());
        let act_lid = actual_library_item_id.map(str::trim).filter(|s| !s.is_empty());
        let effective_act_id = act_aid.or(act_cid).or(act_lid);

        let cached_actual = act_aid
            .and_then(|aid| self.track_cache.get(aid))
            .or_else(|| act_cid.and_then(|cid| self.track_cache.get(cid)))
            .or_else(|| act_lid.and_then(|lid| self.track_cache.get(lid)));
        let resolved_actual_title: Option<String> = actual_title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                cached_actual
                    .map(|m| m.title.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            });
        let resolved_actual_artist: Option<String> = actual_artist
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                cached_actual
                    .map(|m| m.artist.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            });

        // Wait until a packet carrying real settled track identity arrives.
        // Keep `pending_expectation` armed past intermediate connecting/loading placeholders
        // (including localized titles like `"正在连接…"` carrying Apple's synthetic DBID=1
        // `DBID:0x0000000000000001-...`, or locale-agnostic unsettled callbacks).
        if resolved_actual_title
            .as_deref()
            .is_some_and(is_transient_playback_placeholder_title)
            || (effective_act_id.is_some_and(is_transient_placeholder_dbid) && !expected_is_dbid1)
            || self.is_unsettled_placeholder_metadata(
                effective_act_id,
                resolved_actual_title.as_deref(),
                resolved_actual_artist.as_deref(),
            )
        {
            return None;
        }

        let Some(PendingPlaybackExpectation::PlayTrack {
            command_id,
            expected_adam_id,
            expected_requested_id,
            expected_library_item_id,
            expected_title,
            expected_artist,
            sent_params_summary,
            ..
        }) = self.pending_expectation.take()
        else {
            return None;
        };

        let exp_aid = expected_adam_id.trim();
        let exp_req = expected_requested_id.trim();
        let exp_lid = expected_library_item_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let exact_id_match = act_aid.is_some_and(|a| {
            (!exp_aid.is_empty() && a == exp_aid)
                || (!exp_req.is_empty() && a == exp_req)
                || exp_lid.is_some_and(|l| a == l)
        }) || act_cid.is_some_and(|c| {
            (!exp_req.is_empty() && c == exp_req) || (!exp_aid.is_empty() && c == exp_aid)
        }) || act_lid.is_some_and(|l| {
            exp_lid.is_some_and(|el| l == el)
                || (!exp_aid.is_empty() && l == exp_aid)
                || (!exp_req.is_empty() && l == exp_req)
        });
        if exact_id_match {
            return None;
        }

        let expected_meta = CachedTrackMeta {
            title: expected_title.clone(),
            artist: expected_artist.clone(),
            ..CachedTrackMeta::default()
        };
        let alias_match = effective_act_id.is_some_and(|a| {
            (!exp_req.is_empty()
                && should_alias_cached_track_meta_with_identities(
                    exp_req,
                    a,
                    &expected_meta,
                    resolved_actual_title.as_deref(),
                    resolved_actual_artist.as_deref(),
                    act_cid,
                    act_lid,
                    (!exp_req.is_empty()).then_some(exp_req),
                    exp_lid,
                ))
                || (!exp_aid.is_empty()
                    && should_alias_cached_track_meta_with_identities(
                        exp_aid,
                        a,
                        &expected_meta,
                        resolved_actual_title.as_deref(),
                        resolved_actual_artist.as_deref(),
                        act_cid,
                        act_lid,
                        (!exp_req.is_empty()).then_some(exp_req),
                        exp_lid,
                    ))
        });
        if alias_match {
            return None;
        }

        let exp_title_norm = crate::backends::normalize_match_text(&expected_title);
        let act_title_norm = resolved_actual_title
            .as_deref()
            .map(crate::backends::normalize_match_text)
            .unwrap_or_default();
        if !exp_title_norm.is_empty() && !act_title_norm.is_empty() && act_title_norm == exp_title_norm
        {
            return None;
        }

        let report = self.compat_report_snapshot();
        let actual_title_str = resolved_actual_title.unwrap_or_default();
        let actual_aid_str = effective_act_id.unwrap_or_default().to_string();
        let exp_disp = if expected_title.is_empty() {
            expected_adam_id.as_str()
        } else {
            expected_title.as_str()
        };
        let act_disp = if actual_title_str.is_empty() {
            actual_aid_str.as_str()
        } else {
            actual_title_str.as_str()
        };
        let summary = format!("请求播放《{exp_disp}》，实际播放了《{act_disp}》");
        let detail = format!(
            "来源={} · 期望={}({}) · 实际={}({}) · pqi={:?} · 版本={} · 方案={}/{}",
            source_tag,
            exp_disp,
            expected_adam_id,
            act_disp,
            actual_aid_str,
            actual_pqi,
            report.version_display(),
            report.profile_id.as_str(),
            report.resolution_source.as_str(),
        );
        let event = PlaybackMismatchEvent {
            id: NEXT_MISMATCH_EVENT_ID.fetch_add(1, Ordering::AcqRel),
            kind: "play_track_mismatch".to_string(),
            timestamp_display: format_local_hms(),
            command_name: "StartOrQueuePlayback".to_string(),
            command_id,
            expected_title,
            expected_adam_id,
            actual_title: actual_title_str,
            actual_adam_id: actual_aid_str,
            err_code: 0,
            summary,
            detail,
            is_agent_outdated: report.is_outdated,
        };
        self.push_mismatch_event(event.clone());
        Some(MismatchLogRecord {
            event,
            report,
            sent_params_summary,
            actual_pqi,
        })
    }

    /// Clears a pending `SkipTrack` watch immediately once track identity (`pqi_id` or `adam_id`) changes.
    pub(in crate::am_agent) fn clear_skip_expectation_if_track_changed(
        &mut self,
        new_pqi: Option<u64>,
        new_adam_id: Option<&str>,
    ) {
        let should_clear = match self.pending_expectation.as_ref() {
            Some(PendingPlaybackExpectation::SkipTrack {
                from_pqi,
                from_adam_id,
                ..
            }) => {
                let pqi_changed =
                    from_pqi.is_some() && new_pqi.is_some() && new_pqi != *from_pqi;
                let aid_changed = from_adam_id.as_deref().is_some_and(|old| {
                    new_adam_id.is_some_and(|cur| !cur.is_empty() && cur != old)
                });
                pqi_changed || aid_changed
            }
            _ => false,
        };
        if should_clear {
            self.pending_expectation = None;
        }
    }

    /// Evaluates whether a pending `SkipNext` / `SkipPrevious` failed to take effect after ~1.6s.
    pub(in crate::am_agent) fn evaluate_skip_noop(&mut self, now: Instant) -> Option<MismatchLogRecord> {
        enum Action {
            None,
            ClearStale,
            CheckSkip,
        }
        let action = match self.pending_expectation.as_ref() {
            Some(PendingPlaybackExpectation::PlayTrack {
                cmd_epoch, sent_at, ..
            }) => {
                if *cmd_epoch != self.cmd_epoch
                    || now.saturating_duration_since(*sent_at) >= PLAY_TRACK_EXPECTATION_MAX_AGE
                {
                    Action::ClearStale
                } else {
                    Action::None
                }
            }
            Some(PendingPlaybackExpectation::SkipTrack {
                cmd_epoch, sent_at, ..
            }) => {
                if *cmd_epoch != self.cmd_epoch {
                    Action::ClearStale
                } else if now.saturating_duration_since(*sent_at) >= SKIP_NOOP_DETECT_DELAY {
                    Action::CheckSkip
                } else {
                    Action::None
                }
            }
            None => Action::None,
        };

        match action {
            Action::None => return None,
            Action::ClearStale => {
                self.pending_expectation = None;
                return None;
            }
            Action::CheckSkip => {}
        }

        let Some(PendingPlaybackExpectation::SkipTrack {
            action: skip_action,
            command_id,
            from_pqi,
            from_adam_id,
            from_title,
            from_pos_sec,
            has_adjacent_track,
            expected_next_title,
            expected_next_adam_id,
            saw_backend_restart_pos,
            ..
        }) = self.pending_expectation.take()
        else {
            return None;
        };

        let was_transition_still_pending =
            from_pqi.is_some() && self.transition_from_pqi == from_pqi;
        if was_transition_still_pending {
            self.transition_from_pqi = None;
        }

        if !has_adjacent_track {
            return None;
        }
        if !self.active || self.status == "Stopped" {
            return None;
        }
        if from_pqi.is_none() && from_adam_id.is_none() {
            return None;
        }

        let pqi_changed = from_pqi.is_some() && self.pqi_id.is_some() && self.pqi_id != from_pqi;
        let adam_changed = from_adam_id
            .as_deref()
            .is_some_and(|old| self.adam_id.as_deref().is_some_and(|cur| !cur.is_empty() && cur != old));
        if pqi_changed || adam_changed {
            return None;
        }

        let cur_pos = self.current_position_sec();
        // Standard Apple Music behavior: pressing Previous after > 3.0s restarts the current song from 0:00.
        let is_prev_restart = skip_action == "prev"
            && from_pos_sec > 3.0
            && cur_pos < 2.5
            && (saw_backend_restart_pos || !was_transition_still_pending);
        if is_prev_restart {
            return None;
        }

        let report = self.compat_report_snapshot();
        let command_name = if skip_action == "next" {
            "SkipNext"
        } else {
            "SkipPrevious"
        };
        let actual_title = if !self.title.is_empty() {
            self.title.clone()
        } else {
            from_title
        };
        let actual_adam_id = self
            .adam_id
            .clone()
            .or(from_adam_id)
            .unwrap_or_default();
        let actual_disp = if actual_title.is_empty() {
            actual_adam_id.as_str()
        } else {
            actual_title.as_str()
        };
        let summary = format!("切歌指令 {command_name} ({command_id}) 未生效，仍停留在《{actual_disp}》");
        let detail = format!(
            "动作={} · 起始进度={:.1}s -> 当前={:.1}s · 期望切换至={}({}) · 实际仍为={}({}) · pqi={:?} · 版本={} · 方案={}/{}",
            skip_action,
            from_pos_sec,
            cur_pos,
            expected_next_title,
            expected_next_adam_id,
            actual_disp,
            actual_adam_id,
            self.pqi_id,
            report.version_display(),
            report.profile_id.as_str(),
            report.resolution_source.as_str(),
        );
        let sent_params_summary = format!(
            "action={skip_action}, from_pos={from_pos_sec:.1}s, has_adjacent={has_adjacent_track}"
        );
        let event = PlaybackMismatchEvent {
            id: NEXT_MISMATCH_EVENT_ID.fetch_add(1, Ordering::AcqRel),
            kind: "skip_noop".to_string(),
            timestamp_display: format_local_hms(),
            command_name: command_name.to_string(),
            command_id,
            expected_title: expected_next_title,
            expected_adam_id: expected_next_adam_id,
            actual_title,
            actual_adam_id,
            err_code: 0,
            summary,
            detail,
            is_agent_outdated: report.is_outdated,
        };
        self.push_mismatch_event(event.clone());
        Some(MismatchLogRecord {
            event,
            report,
            sent_params_summary,
            actual_pqi: self.pqi_id,
        })
    }

}

/// Lightweight (<1 KiB) rollback snapshot captured before an explicit skip (`StartOrQueuePlayback`)
/// so a failed IPC send restores playback state and epoch invariants identically to a full
/// `SharedSnapshot` restore WITHOUT cloning the 10–30 MiB queue, track-meta, traits, or HLS caches.
#[derive(Clone, Debug)]
pub(in crate::am_agent) struct PrevTrackRollbackState {
    pub active: bool,
    pub status: String,
    pub adam_id: Option<String>,
    pub requested_track_id: Option<String>,
    pub requested_library_item_id: Option<String>,
    pub pqi_id: Option<u64>,
    pub current_descriptor: Option<PlistValue>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_sec: f64,
    pub artwork_url: Option<String>,
    pub audio_quality: Option<String>,
    pub desired_playing: bool,
    pub play_btn_shows_pause: bool,
    pub anchor_pos_sec: f64,
    pub anchor_instant: Option<Instant>,
    pub track_started_at: Option<Instant>,
    pub awaiting_audio_onset: bool,
    pub onset_playing_confirmed_at: Option<Instant>,
    pub scrubber_indeterminate: bool,
    pub can_be_positioned: bool,
    pub audio_onset_watch_epoch: u64,
    pub stream_specs: Option<crate::audio_viz::StreamAudioSpecs>,
    pub cmd_epoch: u64,
    pub resolved_epoch: u64,
    pub settled_play_epoch: u64,
    pub pending_play_tracks: bool,
    pub transition_from_pqi: Option<u64>,
    pub pending_expectation: Option<PendingPlaybackExpectation>,
}

impl SharedSnapshot {
    pub(in crate::am_agent) fn capture_prev_rollback_state(&self) -> PrevTrackRollbackState {
        PrevTrackRollbackState {
            active: self.active,
            status: self.status.clone(),
            adam_id: self.adam_id.clone(),
            requested_track_id: self.requested_track_id.clone(),
            requested_library_item_id: self.requested_library_item_id.clone(),
            pqi_id: self.pqi_id,
            current_descriptor: self.current_descriptor.clone(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            duration_sec: self.duration_sec,
            artwork_url: self.artwork_url.clone(),
            audio_quality: self.audio_quality.clone(),
            desired_playing: self.desired_playing,
            play_btn_shows_pause: self.play_btn_shows_pause,
            anchor_pos_sec: self.anchor_pos_sec,
            anchor_instant: self.anchor_instant,
            track_started_at: self.track_started_at,
            awaiting_audio_onset: self.awaiting_audio_onset,
            onset_playing_confirmed_at: self.onset_playing_confirmed_at,
            scrubber_indeterminate: self.scrubber_indeterminate,
            can_be_positioned: self.can_be_positioned,
            audio_onset_watch_epoch: self.audio_onset_watch_epoch,
            stream_specs: self.stream_specs.clone(),
            cmd_epoch: self.cmd_epoch,
            resolved_epoch: self.resolved_epoch,
            settled_play_epoch: self.settled_play_epoch,
            pending_play_tracks: self.pending_play_tracks,
            transition_from_pqi: self.transition_from_pqi,
            pending_expectation: self.pending_expectation.clone(),
        }
    }

    pub(in crate::am_agent) fn restore_from_prev_rollback(&mut self, saved: PrevTrackRollbackState) {
        self.active = saved.active;
        self.status = saved.status;
        self.adam_id = saved.adam_id;
        self.requested_track_id = saved.requested_track_id;
        self.requested_library_item_id = saved.requested_library_item_id;
        self.pqi_id = saved.pqi_id;
        self.current_descriptor = saved.current_descriptor;
        self.title = saved.title;
        self.artist = saved.artist;
        self.album = saved.album;
        self.duration_sec = saved.duration_sec;
        self.artwork_url = saved.artwork_url;
        self.audio_quality = saved.audio_quality;
        self.desired_playing = saved.desired_playing;
        self.play_btn_shows_pause = saved.play_btn_shows_pause;
        self.anchor_pos_sec = saved.anchor_pos_sec;
        self.anchor_instant = saved.anchor_instant;
        self.track_started_at = saved.track_started_at;
        self.awaiting_audio_onset = saved.awaiting_audio_onset;
        self.onset_playing_confirmed_at = saved.onset_playing_confirmed_at;
        self.scrubber_indeterminate = saved.scrubber_indeterminate;
        self.can_be_positioned = saved.can_be_positioned;
        self.audio_onset_watch_epoch = saved.audio_onset_watch_epoch;
        self.stream_specs = saved.stream_specs;
        self.cmd_epoch = saved.cmd_epoch;
        let saved_preflight_in_progress =
            saved.pending_play_tracks || saved.transition_from_pqi.is_some();
        self.resolved_epoch = if saved_preflight_in_progress {
            saved.resolved_epoch
        } else {
            saved.resolved_epoch.max(saved.cmd_epoch)
        };
        self.settled_play_epoch = saved.settled_play_epoch;
        self.cmd_in_flight = false;
        self.pending_play_tracks = saved.pending_play_tracks;
        self.transition_from_pqi = saved.transition_from_pqi;
        self.pending_expectation = saved.pending_expectation;
    }

    /// Restores rollback state from a full `SharedSnapshot` (used by unit tests).
    #[cfg(test)]
    pub(in crate::am_agent) fn restore_from_prev_backup(&mut self, saved: SharedSnapshot) {
        self.restore_from_prev_rollback(saved.capture_prev_rollback_state());
    }
}
