use super::*;

thread_local! {
    /// `(track_slice_o1_sig(local_songs, local_lib_rev), matched_cover_count)` so the Local Music
    /// header computes cover-match counts in O(1) amortized time per frame.
    static LOCAL_ART_STATS_CACHE: std::cell::Cell<Option<((u64, usize, usize, u64, u64), usize)>> =
        const { std::cell::Cell::new(None) };
    /// Memoized middle-elided folder path labels keyed by `(hash(path, size, weight), max_w_half_px)`
    /// so steady-state Local Music Folder tab frames do zero string splits or `format!` allocs.
    static FOLDER_PATH_FIT_CACHE: std::cell::RefCell<HashMap<(u64, u32), String>> =
        std::cell::RefCell::new(HashMap::new());
}

/// Formats a local track's byte size (`90.2M`, `12.4M`, `845K`, or `--` when unknown/remote).
pub fn format_local_file_size(bytes: u64) -> String {
    local_media::format_file_size_mb(bytes)
}

/// Natural case-insensitive collation with deterministic tie-breaking (`"Track 2" < "Track 10"`,
/// `"5:20AM" < "12:00AM"`, case-folded Unicode chars). Zero heap allocations.
pub fn natural_cmp_ci(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut ia = 0usize;
    let mut ib = 0usize;

    while ia < ab.len() && ib < bb.len() {
        if ab[ia].is_ascii_digit() && bb[ib].is_ascii_digit() {
            let sa = ia;
            while ia < ab.len() && ab[ia].is_ascii_digit() {
                ia += 1;
            }
            let sb = ib;
            while ib < bb.len() && bb[ib].is_ascii_digit() {
                ib += 1;
            }
            let mut za = sa;
            while za < ia && ab[za] == b'0' {
                za += 1;
            }
            let mut zb = sb;
            while zb < ib && bb[zb] == b'0' {
                zb += 1;
            }
            let na = &ab[za..ia];
            let nb = &bb[zb..ib];
            match na.len().cmp(&nb.len()).then_with(|| na.cmp(nb)) {
                Ordering::Equal => {
                    // Preserve numeric-leading-zero determinism only after checking full string
                    continue;
                }
                ord => return ord,
            }
        }

        let ca = a[ia..].chars().next().unwrap();
        let cb = b[ib..].chars().next().unwrap();
        ia += ca.len_utf8();
        ib += cb.len_utf8();

        let ord = ca.to_lowercase().cmp(cb.to_lowercase());
        if ord != Ordering::Equal {
            return ord;
        }
    }

    (ab.len() - ia)
        .cmp(&(bb.len() - ib))
        .then_with(|| a.cmp(b))
}

/// Sorts a slice of local tracks stably according to `mode` using natural case-insensitive
/// collation for text fields, finite duration comparison, and O(N) pre-fetched file size keys.
pub fn sort_local_tracks_in_place<F>(
    tracks: &mut [AgentTrackInput],
    mode: LocalMusicSortMode,
    size_lookup: F,
) where
    F: Fn(&str) -> u64,
{
    use std::cmp::Ordering;

    if mode == LocalMusicSortMode::Default || tracks.len() <= 1 {
        return;
    }

    let cmp_name = |a: &AgentTrackInput, b: &AgentTrackInput| -> Ordering {
        natural_cmp_ci(a.name.trim(), b.name.trim())
            .then_with(|| natural_cmp_ci(a.artist_name.trim(), b.artist_name.trim()))
            .then_with(|| natural_cmp_ci(a.album_name.trim(), b.album_name.trim()))
    };

    match mode {
        LocalMusicSortMode::Default => {}
        LocalMusicSortMode::TitleAsc => {
            tracks.sort_by(|a, b| cmp_name(a, b));
        }
        LocalMusicSortMode::TitleDesc => {
            tracks.sort_by(|a, b| {
                natural_cmp_ci(b.name.trim(), a.name.trim())
                    .then_with(|| natural_cmp_ci(a.artist_name.trim(), b.artist_name.trim()))
                    .then_with(|| natural_cmp_ci(a.album_name.trim(), b.album_name.trim()))
            });
        }
        LocalMusicSortMode::ArtistAsc => {
            tracks.sort_by(|a, b| {
                let ta = a.artist_name.trim();
                let tb = b.artist_name.trim();
                ta.is_empty()
                    .cmp(&tb.is_empty())
                    .then_with(|| natural_cmp_ci(ta, tb))
                    .then_with(|| cmp_name(a, b))
            });
        }
        LocalMusicSortMode::ArtistDesc => {
            tracks.sort_by(|a, b| {
                let ta = a.artist_name.trim();
                let tb = b.artist_name.trim();
                ta.is_empty()
                    .cmp(&tb.is_empty())
                    .then_with(|| natural_cmp_ci(tb, ta))
                    .then_with(|| cmp_name(a, b))
            });
        }
        LocalMusicSortMode::AlbumAsc => {
            tracks.sort_by(|a, b| {
                let ta = a.album_name.trim();
                let tb = b.album_name.trim();
                ta.is_empty()
                    .cmp(&tb.is_empty())
                    .then_with(|| natural_cmp_ci(ta, tb))
                    .then_with(|| cmp_name(a, b))
            });
        }
        LocalMusicSortMode::AlbumDesc => {
            tracks.sort_by(|a, b| {
                let ta = a.album_name.trim();
                let tb = b.album_name.trim();
                ta.is_empty()
                    .cmp(&tb.is_empty())
                    .then_with(|| natural_cmp_ci(tb, ta))
                    .then_with(|| cmp_name(a, b))
            });
        }
        LocalMusicSortMode::DurationAsc | LocalMusicSortMode::DurationDesc => {
            let desc = mode == LocalMusicSortMode::DurationDesc;
            tracks.sort_by(|a, b| {
                let da = if a.duration_sec.is_finite() && a.duration_sec >= 0.0 {
                    a.duration_sec
                } else {
                    0.0
                };
                let db = if b.duration_sec.is_finite() && b.duration_sec >= 0.0 {
                    b.duration_sec
                } else {
                    0.0
                };
                let primary = if desc {
                    db.total_cmp(&da)
                } else {
                    da.total_cmp(&db)
                };
                primary.then_with(|| cmp_name(a, b))
            });
        }
        LocalMusicSortMode::SizeAsc | LocalMusicSortMode::SizeDesc => {
            let desc = mode == LocalMusicSortMode::SizeDesc;
            let mut keyed: Vec<(u64, usize, AgentTrackInput)> = tracks
                .iter()
                .enumerate()
                .map(|(idx, tr)| (size_lookup(&tr.id), idx, tr.clone()))
                .collect();
            keyed.sort_by(|a, b| {
                let primary = if desc { b.0.cmp(&a.0) } else { a.0.cmp(&b.0) };
                primary
                    .then_with(|| cmp_name(&a.2, &b.2))
                    .then_with(|| a.1.cmp(&b.1))
            });
            for (dst, (_, _, tr)) in tracks.iter_mut().zip(keyed.into_iter()) {
                *dst = tr;
            }
        }
    }
}

/// Sorts detail-page tracks stably according to `mode`, reusing `sort_local_tracks_in_place`
/// for Title / Artist / Album / Duration and reversing original order on `Default` + `descending`.
/// (`DetailSortField::Year` applies only to artist release shelves and leaves tracks untouched.)
pub fn sort_detail_tracks_in_place(tracks: &mut [AgentTrackInput], mode: DetailSortMode) {
    if tracks.len() <= 1 {
        return;
    }
    match mode.field {
        DetailSortField::Default => {
            if mode.descending {
                tracks.reverse();
            }
        }
        DetailSortField::Title => {
            let lm = if mode.descending {
                LocalMusicSortMode::TitleDesc
            } else {
                LocalMusicSortMode::TitleAsc
            };
            sort_local_tracks_in_place(tracks, lm, |_| 0);
        }
        DetailSortField::Artist => {
            let lm = if mode.descending {
                LocalMusicSortMode::ArtistDesc
            } else {
                LocalMusicSortMode::ArtistAsc
            };
            sort_local_tracks_in_place(tracks, lm, |_| 0);
        }
        DetailSortField::Album => {
            let lm = if mode.descending {
                LocalMusicSortMode::AlbumDesc
            } else {
                LocalMusicSortMode::AlbumAsc
            };
            sort_local_tracks_in_place(tracks, lm, |_| 0);
        }
        DetailSortField::Duration => {
            let lm = if mode.descending {
                LocalMusicSortMode::DurationDesc
            } else {
                LocalMusicSortMode::DurationAsc
            };
            sort_local_tracks_in_place(tracks, lm, |_| 0);
        }
        DetailSortField::Year => {}
    }
}

/// Extracts a standalone 4-digit release year (`1900..=2100`) from a `MediaCardItem`'s metadata.
pub fn extract_media_card_year(card: &MediaCardItem) -> Option<u32> {
    let find_in = |s: &str| -> Option<u32> {
        let b = s.as_bytes();
        let mut i = 0usize;
        while i + 4 <= b.len() {
            if b[i..i + 4].iter().all(u8::is_ascii_digit) {
                let prev_digit = i > 0 && b[i - 1].is_ascii_digit();
                let next_digit = i + 4 < b.len() && b[i + 4].is_ascii_digit();
                if !prev_digit && !next_digit {
                    if let Ok(yr) = s[i..i + 4].parse::<u32>() {
                        if (1900..=2100).contains(&yr) {
                            return Some(yr);
                        }
                    }
                }
                i += 4;
            } else {
                i += 1;
            }
        }
        None
    };
    find_in(&card.subtitle).or_else(|| card.badge.as_deref().and_then(find_in))
}

/// Returns a borrowed slice when `mode` leaves `cards` unchanged, or a stably sorted copy for
/// artist release shelves (`Default` desc, `Title` / `Album`, or `Year` with unknown years last).
pub fn sort_media_cards(
    cards: &[MediaCardItem],
    mode: DetailSortMode,
) -> std::borrow::Cow<'_, [MediaCardItem]> {
    use std::borrow::Cow;
    if cards.len() <= 1 {
        return Cow::Borrowed(cards);
    }
    match mode.field {
        DetailSortField::Default => {
            if mode.descending {
                let mut v = cards.to_vec();
                v.reverse();
                Cow::Owned(v)
            } else {
                Cow::Borrowed(cards)
            }
        }
        DetailSortField::Title | DetailSortField::Album => {
            let mut v = cards.to_vec();
            if mode.descending {
                v.sort_by(|a, b| natural_cmp_ci(b.title.trim(), a.title.trim()));
            } else {
                v.sort_by(|a, b| natural_cmp_ci(a.title.trim(), b.title.trim()));
            }
            Cow::Owned(v)
        }
        DetailSortField::Year => {
            let mut keyed: Vec<(Option<u32>, MediaCardItem)> = cards
                .iter()
                .map(|c| (extract_media_card_year(c), c.clone()))
                .collect();
            keyed.sort_by(|(ya, ca), (yb, cb)| match (ya, yb) {
                (Some(a), Some(b)) => {
                    let ord = if mode.descending { b.cmp(a) } else { a.cmp(b) };
                    ord.then_with(|| natural_cmp_ci(ca.title.trim(), cb.title.trim()))
                }
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => natural_cmp_ci(ca.title.trim(), cb.title.trim()),
            });
            Cow::Owned(keyed.into_iter().map(|(_, c)| c).collect())
        }
        DetailSortField::Artist | DetailSortField::Duration => Cow::Borrowed(cards),
    }
}

fn normalize_folder_display_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // Preserve display labels like `"NAS / Subsonic"` or `"NAS / 远程曲库"` instead of turning ` / ` into `\`.
    if trimmed.contains(" / ") && !trimmed.contains('\\') && !trimmed.contains(":/") {
        return trimmed.to_string();
    }
    let mut s = trimmed.replace('/', "\\");
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s
}

/// Middle-elides deep Windows directory paths (`C:\Users\Administrator\Music\24bit高音质` ->
/// `C:\…\Music\24bit高音质`) when the full path exceeds `max_w`, so sibling subfolders under a
/// common root always remain visually distinct.
fn format_folder_path_to_fit(
    r: &mut D2DRenderer,
    path: &str,
    max_w: f32,
    font_size: f32,
    weight: u16,
) -> String {
    let size_tenths = (font_size * 10.0).round().clamp(60.0, 1200.0) as u16;
    let max_w_q = (max_w.max(0.0) * 2.0).round() as u32;
    let mut h64: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in path.as_bytes() {
        h64 ^= b as u64;
        h64 = h64.wrapping_mul(0x0100_0000_01b3);
    }
    h64 ^= ((size_tenths as u64) << 48) | ((weight as u64) << 32) | (path.len() as u64);
    h64 = h64.wrapping_mul(0x0100_0000_01b3);
    let cache_key = (h64, max_w_q);

    if let Some(hit) = FOLDER_PATH_FIT_CACHE.with(|c| c.borrow().get(&cache_key).cloned()) {
        return hit;
    }

    let fitted = if r.measure_single_line_text_width(path, font_size, weight) <= max_w {
        path.to_string()
    } else {
        let sep = if path.contains('\\') { '\\' } else { '/' };
        let parts: Vec<&str> = path.split(sep).filter(|p| !p.is_empty()).collect();
        if parts.len() <= 2 {
            path.to_string()
        } else {
            let head = if path.starts_with("\\\\") {
                format!("\\\\{}", parts[0])
            } else {
                parts[0].to_string()
            };
            let last = parts[parts.len() - 1];
            // Try keeping parent + leaf (`C:\…\Music\24bit高音质`) first, then leaf only (`C:\…\24bit高音质`).
            let two_tail_opt = if parts.len() >= 3 {
                let two_tail = format!("{head}{sep}…{sep}{}{sep}{last}", parts[parts.len() - 2]);
                (r.measure_single_line_text_width(&two_tail, font_size, weight) <= max_w)
                    .then_some(two_tail)
            } else {
                None
            };
            if let Some(two_tail) = two_tail_opt {
                two_tail
            } else {
                let one_tail = format!("{head}{sep}…{sep}{last}");
                if r.measure_single_line_text_width(&one_tail, font_size, weight) <= max_w {
                    one_tail
                } else {
                    format!("…{sep}{last}")
                }
            }
        }
    };

    FOLDER_PATH_FIT_CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if map.len() >= 256 {
            map.clear();
        }
        map.insert(cache_key, fitted.clone());
    });
    fitted
}

fn track_matches_local_query(tr: &AgentTrackInput, ql: &str) -> bool {
    if ql.is_empty() {
        return true;
    }
    tr.name.to_lowercase().contains(ql)
        || tr.artist_name.to_lowercase().contains(ql)
        || tr.album_name.to_lowercase().contains(ql)
}

fn first_avatar_initial(label: &str) -> String {
    label
        .trim()
        .chars()
        .find(|c| !c.is_whitespace())
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "?".to_string())
}

/// Groups local tracks by unique artist name, sorted cleanly (unknown artist last),
/// with integrated search filtering across artist names and track metadata.
pub fn group_local_tracks_by_artist(
    tracks: &[AgentTrackInput],
    query: &str,
) -> Vec<LocalMusicGroup> {
    let ql = query.trim().to_lowercase();
    let mut buckets: HashMap<String, (String, Vec<usize>)> = HashMap::new();
    for (i, tr) in tracks.iter().enumerate() {
        let trimmed = tr.artist_name.trim();
        let display = if trimmed.is_empty() { "未知艺人" } else { trimmed };
        let key = display.to_lowercase();
        let entry = buckets
            .entry(key)
            .or_insert_with(|| (display.to_string(), Vec::new()));
        entry.1.push(i);
    }

    let mut groups: Vec<LocalMusicGroup> = Vec::with_capacity(buckets.len());
    for (key, (label, indices)) in buckets {
        let label_matches = ql.is_empty() || key.contains(&ql);
        let filtered_tracks: Vec<AgentTrackInput> = if label_matches {
            indices.iter().map(|&i| tracks[i].clone()).collect()
        } else {
            indices
                .iter()
                .filter(|&&i| track_matches_local_query(&tracks[i], &ql))
                .map(|&i| tracks[i].clone())
                .collect()
        };
        if filtered_tracks.is_empty() {
            continue;
        }
        let artwork_url = filtered_tracks
            .iter()
            .find_map(|t| t.artwork_url.clone().filter(|u| !u.is_empty()));
        let track_count = filtered_tracks.len();
        groups.push(LocalMusicGroup {
            key,
            label,
            track_count,
            artwork_url,
            tracks: filtered_tracks,
        });
    }

    groups.sort_by(|a, b| {
        let a_unk = a.label == "未知艺人";
        let b_unk = b.label == "未知艺人";
        a_unk
            .cmp(&b_unk)
            .then_with(|| a.key.cmp(&b.key))
            .then_with(|| a.label.cmp(&b.label))
    });
    groups
}

/// Groups local tracks by unique album name, sorted cleanly (unknown album last),
/// with integrated search filtering across album titles and track metadata.
pub fn group_local_tracks_by_album(
    tracks: &[AgentTrackInput],
    query: &str,
) -> Vec<LocalMusicGroup> {
    let ql = query.trim().to_lowercase();
    let mut buckets: HashMap<String, (String, Vec<usize>)> = HashMap::new();
    for (i, tr) in tracks.iter().enumerate() {
        let trimmed = tr.album_name.trim();
        let display = if trimmed.is_empty() { "未知专辑" } else { trimmed };
        let key = display.to_lowercase();
        let entry = buckets
            .entry(key)
            .or_insert_with(|| (display.to_string(), Vec::new()));
        entry.1.push(i);
    }

    let mut groups: Vec<LocalMusicGroup> = Vec::with_capacity(buckets.len());
    for (key, (label, indices)) in buckets {
        let label_matches = ql.is_empty() || key.contains(&ql);
        let filtered_tracks: Vec<AgentTrackInput> = if label_matches {
            indices.iter().map(|&i| tracks[i].clone()).collect()
        } else {
            indices
                .iter()
                .filter(|&&i| track_matches_local_query(&tracks[i], &ql))
                .map(|&i| tracks[i].clone())
                .collect()
        };
        if filtered_tracks.is_empty() {
            continue;
        }
        let artwork_url = filtered_tracks
            .iter()
            .find_map(|t| t.artwork_url.clone().filter(|u| !u.is_empty()));
        let track_count = filtered_tracks.len();
        groups.push(LocalMusicGroup {
            key,
            label,
            track_count,
            artwork_url,
            tracks: filtered_tracks,
        });
    }

    groups.sort_by(|a, b| {
        let a_unk = a.label == "未知专辑";
        let b_unk = b.label == "未知专辑";
        a_unk
            .cmp(&b_unk)
            .then_with(|| a.key.cmp(&b.key))
            .then_with(|| a.label.cmp(&b.label))
    });
    groups
}

/// Groups local tracks by parent directory path, sorted cleanly, with search filtering
/// across folder paths and track metadata.
pub fn group_local_tracks_by_folder(
    tracks: &[AgentTrackInput],
    folder_paths: &HashMap<String, String>,
    query: &str,
) -> Vec<LocalMusicGroup> {
    let ql = query.trim().to_lowercase();
    let mut buckets: HashMap<String, (String, Vec<usize>)> = HashMap::new();
    for (i, tr) in tracks.iter().enumerate() {
        let raw_dir = folder_paths
            .get(&tr.id)
            .cloned()
            .or_else(|| local_media::find_local_track_folder_path(&tr.id))
            .unwrap_or_else(|| {
                if tr.id.starts_with("subsonic:") || tr.id.starts_with("webdav:") {
                    "NAS / 远程曲库".to_string()
                } else {
                    "未知目录".to_string()
                }
            });
        let display = normalize_folder_display_path(&raw_dir);
        let display = if display.is_empty() {
            "未知目录".to_string()
        } else {
            display
        };
        let key = display.to_lowercase();
        let entry = buckets
            .entry(key)
            .or_insert_with(|| (display, Vec::new()));
        entry.1.push(i);
    }

    let mut groups: Vec<LocalMusicGroup> = Vec::with_capacity(buckets.len());
    for (key, (label, indices)) in buckets {
        let label_matches = ql.is_empty() || key.contains(&ql);
        let filtered_tracks: Vec<AgentTrackInput> = if label_matches {
            indices.iter().map(|&i| tracks[i].clone()).collect()
        } else {
            indices
                .iter()
                .filter(|&&i| track_matches_local_query(&tracks[i], &ql))
                .map(|&i| tracks[i].clone())
                .collect()
        };
        if filtered_tracks.is_empty() {
            continue;
        }
        let artwork_url = filtered_tracks
            .iter()
            .find_map(|t| t.artwork_url.clone().filter(|u| !u.is_empty()));
        let track_count = filtered_tracks.len();
        groups.push(LocalMusicGroup {
            key,
            label,
            track_count,
            artwork_url,
            tracks: filtered_tracks,
        });
    }

    groups.sort_by(|a, b| {
        let a_unk = a.label == "未知目录";
        let b_unk = b.label == "未知目录";
        a_unk
            .cmp(&b_unk)
            .then_with(|| a.key.cmp(&b.key))
            .then_with(|| a.label.cmp(&b.label))
    });
    groups
}

/// Detects existing Windows standard music/download folders (`我的音乐`, `下载`) for the
/// `选择本地文件夹` modal quick-toggle checklist.
pub fn detect_windows_standard_music_dirs() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(profile) = std::env::var("USERPROFILE") else {
        return out;
    };
    let root = std::path::PathBuf::from(profile);
    for (label, sub) in [("我的音乐", "Music"), ("下载", "Downloads")] {
        let p = root.join(sub);
        if p.is_dir() {
            out.push((
                label.to_string(),
                normalize_folder_display_path(&p.to_string_lossy()),
            ));
        }
    }
    out
}

/// Builds the checklist entries for the `选择本地文件夹` modal from configured `local_sources`
/// plus optional standard quick-toggle directories.
pub fn build_local_folder_modal_entries(
    sources: &[LocalNasSource],
    standard_dirs: &[(String, String)],
) -> Vec<LocalFolderModalEntry> {
    let mut entries = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();

    for (std_label, std_path) in standard_dirs {
        let norm = normalize_folder_display_path(std_path);
        if norm.is_empty() {
            continue;
        }
        let key = norm.to_lowercase();
        if !seen_keys.insert(key.clone()) {
            continue;
        }
        let matched = sources.iter().find(|s| {
            s.kind == LocalSourceKind::LocalFolder
                && normalize_folder_display_path(&s.path_or_url).to_lowercase() == key
        });
        entries.push(LocalFolderModalEntry {
            label: std_label.clone(),
            path: norm,
            checked: matched.is_some_and(|s| s.enabled),
            is_standard: true,
            existing_source_id: matched.map(|s| s.id.clone()),
        });
    }

    for src in sources {
        if src.kind != LocalSourceKind::LocalFolder {
            continue;
        }
        let norm = normalize_folder_display_path(&src.path_or_url);
        if norm.is_empty() {
            continue;
        }
        let key = norm.to_lowercase();
        if !seen_keys.insert(key) {
            continue;
        }
        entries.push(LocalFolderModalEntry {
            label: norm.clone(),
            path: norm,
            checked: src.enabled,
            is_standard: false,
            existing_source_id: Some(src.id.clone()),
        });
    }

    entries
}

/// Applies the `选择本地文件夹` modal checklist back to `settings.local_sources`.
/// Preserves all non-`LocalFolder` sources (SMB/WebDAV/Subsonic) untouched.
/// Returns `true` if any source was added or had its `enabled` state changed.
pub fn apply_local_folder_modal_entries(
    sources: &mut Vec<LocalNasSource>,
    entries: &[LocalFolderModalEntry],
) -> bool {
    let mut changed = false;
    for entry in entries {
        let norm = normalize_folder_display_path(&entry.path);
        if norm.is_empty() {
            continue;
        }
        let key = norm.to_lowercase();
        let src_id = local_media::make_source_id(LocalSourceKind::LocalFolder, &norm);
        if let Some(existing) = sources.iter_mut().find(|s| {
            s.kind == LocalSourceKind::LocalFolder
                && (s.id == src_id
                    || entry
                        .existing_source_id
                        .as_deref()
                        .is_some_and(|eid| eid == s.id)
                    || normalize_folder_display_path(&s.path_or_url).to_lowercase() == key)
        }) {
            if existing.enabled != entry.checked {
                existing.enabled = entry.checked;
                changed = true;
            }
        } else if entry.checked {
            let name = std::path::Path::new(&norm)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| entry.label.clone());
            sources.push(LocalNasSource {
                id: src_id,
                name,
                kind: LocalSourceKind::LocalFolder,
                path_or_url: norm,
                username: String::new(),
                password: String::new(),
                enabled: true,
                recursive: true,
            });
            changed = true;
        }
    }
    changed
}

fn intersect_rect(a: RectF, b: RectF) -> Option<RectF> {
    let x1 = a.x.max(b.x);
    let y1 = a.y.max(b.y);
    let x2 = a.right().min(b.right());
    let y2 = a.bottom().min(b.bottom());
    if x2 > x1 + 0.5 && y2 > y1 + 0.5 {
        Some(RectF::new(x1, y1, x2 - x1, y2 - y1))
    } else {
        None
    }
}

impl AppUi {
    /// O(1) amortized: count of local tracks that currently have artwork attached.
    pub(in crate::app_ui) fn local_matched_cover_count(&self) -> usize {
        let sig = track_slice_o1_sig(&self.local_songs, self.local_lib_rev);
        LOCAL_ART_STATS_CACHE.with(|cache| {
            if let Some((cached_sig, matched)) = cache.get() {
                if cached_sig == sig {
                    return matched;
                }
            }
            let matched = self
                .local_songs
                .iter()
                .filter(|t| t.artwork_url.as_deref().is_some_and(|u| !u.is_empty()))
                .count();
            cache.set(Some((sig, matched)));
            matched
        })
    }

    /// O(1) amortized: whether any local track still lacks artwork.
    #[cfg(test)]
    pub(in crate::app_ui) fn local_has_missing_artwork(&self) -> bool {
        self.local_matched_cover_count() < self.local_songs.len()
    }

    /// Active 4-tab Local Music view mode derived from `self.local_music_subtab`.
    #[inline]
    pub fn local_music_tab(&self) -> LocalMusicTab {
        LocalMusicTab::from_subtab(self.local_music_subtab)
    }

    /// O(1) lookup for a track's file size in bytes (`0` when unknown/remote).
    pub fn local_track_file_size_bytes(&self, track_id: &str) -> u64 {
        if let Some(&sz) = self.local_track_file_sizes.get(track_id) {
            if sz > 0 {
                return sz;
            }
        }
        local_media::find_local_track_file_size(track_id).unwrap_or(0)
    }

    /// Cached grouped items (`歌手` / `专辑` / `文件夹`) for secondary split views.
    pub fn local_groups_for_tab_arc(&self, tab: LocalMusicTab) -> std::sync::Arc<[LocalMusicGroup]> {
        if tab == LocalMusicTab::Default {
            return std::sync::Arc::from(Vec::<LocalMusicGroup>::new());
        }
        let sig = track_slice_o1_sig(&self.local_songs, self.local_lib_rev);
        let q = self.local_filter_query.trim().to_lowercase();
        let fp_len = self.local_track_folder_paths.len();
        let mut cache = self.cached_local_search.borrow_mut();
        if let Some((ctab, csig, cfp_len, ref cq)) = cache.groups_key {
            if ctab == tab && csig == sig && cfp_len == fp_len && *cq == q {
                return std::sync::Arc::clone(&cache.groups_arc);
            }
        }
        let built = match tab {
            LocalMusicTab::Artists => group_local_tracks_by_artist(&self.local_songs, &q),
            LocalMusicTab::Albums => group_local_tracks_by_album(&self.local_songs, &q),
            LocalMusicTab::Folders => {
                group_local_tracks_by_folder(&self.local_songs, &self.local_track_folder_paths, &q)
            }
            LocalMusicTab::Default => Vec::new(),
        };
        let arc: std::sync::Arc<[LocalMusicGroup]> = std::sync::Arc::from(built);
        cache.groups_key = Some((tab, sig, fp_len, q));
        cache.groups_arc = std::sync::Arc::clone(&arc);
        arc
    }

    /// Resolves the active group index for a split view (`Artists` / `Albums` / `Folders`),
    /// falling back to `Some(0)` if the previously selected key is absent.
    pub fn selected_local_group_index(
        &self,
        tab: LocalMusicTab,
        groups: &[LocalMusicGroup],
    ) -> Option<usize> {
        if groups.is_empty() {
            return None;
        }
        let desired = match tab {
            LocalMusicTab::Artists => self.local_selected_artist_key.as_deref(),
            LocalMusicTab::Albums => self.local_selected_album_key.as_deref(),
            LocalMusicTab::Folders => self.local_selected_folder_key.as_deref(),
            LocalMusicTab::Default => None,
        };
        desired
            .and_then(|k| groups.iter().position(|g| g.key == k))
            .or(Some(0))
    }

    /// Returns the cached, sorted list of currently visible tracks in the active Local Music tab
    /// (for `默认`: filtered + sorted tracks; for `歌手`/`专辑`/`文件夹`: selected group's sorted tracks).
    /// Keyed by `(local_lib_rev, slice_sig, sizes_len, folders_len, query, sort_mode, tab, group_key)`
    /// so steady-state frames do O(1) `Arc::clone` with zero vector cloning or re-sorting.
    pub fn current_local_visible_tracks_arc(&self) -> std::sync::Arc<[AgentTrackInput]> {
        let tab = self.local_music_tab();
        let sig = track_slice_o1_sig(&self.local_songs, self.local_lib_rev);
        let q = self.local_filter_query.trim().to_lowercase();
        let sz_len = self.local_track_file_sizes.len();
        let fp_len = self.local_track_folder_paths.len();
        let sort_mode = self.local_sort_mode;

        let (group_key, selected_group_arc) = match tab {
            LocalMusicTab::Default => (None, None),
            LocalMusicTab::Artists | LocalMusicTab::Albums | LocalMusicTab::Folders => {
                let groups = self.local_groups_for_tab_arc(tab);
                let sel_idx = self.selected_local_group_index(tab, &groups);
                let gkey = sel_idx.and_then(|i| groups.get(i)).map(|g| g.key.clone());
                (gkey, Some((groups, sel_idx)))
            }
        };

        let key: LocalSortedVisibleKey = (
            self.local_lib_rev,
            sig,
            sz_len,
            fp_len,
            q,
            sort_mode,
            tab,
            group_key,
        );

        {
            let cache = self.cached_local_search.borrow();
            if cache.sorted_visible_key.as_ref() == Some(&key) {
                return std::sync::Arc::clone(&cache.sorted_visible_arc);
            }
        }

        let built: std::sync::Arc<[AgentTrackInput]> = match tab {
            LocalMusicTab::Default => {
                let base = self.filtered_local_songs_arc();
                if sort_mode == LocalMusicSortMode::Default || base.len() <= 1 {
                    base
                } else {
                    let mut v = base.to_vec();
                    sort_local_tracks_in_place(&mut v, sort_mode, |id| {
                        self.local_track_file_size_bytes(id)
                    });
                    std::sync::Arc::from(v)
                }
            }
            LocalMusicTab::Artists | LocalMusicTab::Albums | LocalMusicTab::Folders => {
                let Some((groups, Some(sel_idx))) = selected_group_arc else {
                    return std::sync::Arc::from(Vec::<AgentTrackInput>::new());
                };
                let Some(grp) = groups.get(sel_idx) else {
                    return std::sync::Arc::from(Vec::<AgentTrackInput>::new());
                };
                let mut v = grp.tracks.clone();
                if sort_mode != LocalMusicSortMode::Default && v.len() > 1 {
                    sort_local_tracks_in_place(&mut v, sort_mode, |id| {
                        self.local_track_file_size_bytes(id)
                    });
                }
                std::sync::Arc::from(v)
            }
        };

        let mut cache = self.cached_local_search.borrow_mut();
        cache.sorted_visible_key = Some(key);
        cache.sorted_visible_arc = std::sync::Arc::clone(&built);
        built
    }

    /// Returns the exact list of currently visible tracks in the active Local Music tab
    /// (sorted according to `self.local_sort_mode`).
    pub fn current_local_visible_tracks(&self) -> Vec<AgentTrackInput> {
        self.current_local_visible_tracks_arc().to_vec()
    }

    /// Resolves a single visible track by row index in O(1) from the cached sorted slice.
    pub fn local_visible_track_at(&self, index: usize) -> Option<AgentTrackInput> {
        self.current_local_visible_tracks_arc().get(index).cloned()
    }

    /// Steps restrained Local Music UI animations (batch toolbar morph, tab capsule slide,
    /// sort-change reveal, and `•••` popover spring), snapping immediately when `reduce_motion` is on.
    pub(in crate::app_ui) fn step_local_ui_animations(&mut self, dt: f32) {
        let batch_target = if self.local_batch.active { 1.0f32 } else { 0.0f32 };
        let more_target = if self.local_more_menu_open { 1.0f32 } else { 0.0f32 };
        let search_focus_target = if self.local_filter_focused { 1.0f32 } else { 0.0f32 };
        if self.settings.reduce_motion {
            self.local_anim.batch_t = batch_target;
            self.local_anim.more_popover_t = more_target;
            self.local_anim.sort_reveal_t = 1.0;
            self.local_anim.search_focus_t = search_focus_target;
            if self.local_anim.tab_pill_init {
                self.local_anim.tab_pill_x = self.local_anim.tab_pill_target_x;
                self.local_anim.tab_pill_w = self.local_anim.tab_pill_target_w;
            }
            if self.local_anim.search_w_init {
                self.local_anim.search_w = self.local_anim.search_w_target;
            }
            return;
        }
        let dt_c = dt.clamp(0.001, 0.05);
        let k_batch = 1.0 - (-15.0 * dt_c).exp();
        self.local_anim.batch_t += (batch_target - self.local_anim.batch_t) * k_batch;
        if (batch_target - self.local_anim.batch_t).abs() < 0.004 {
            self.local_anim.batch_t = batch_target;
        }

        let k_more = 1.0 - (-20.0 * dt_c).exp();
        self.local_anim.more_popover_t +=
            (more_target - self.local_anim.more_popover_t) * k_more;
        if (more_target - self.local_anim.more_popover_t).abs() < 0.004 {
            self.local_anim.more_popover_t = more_target;
        }

        if self.local_anim.sort_reveal_t < 1.0 {
            let k_sort = 1.0 - (-14.0 * dt_c).exp();
            self.local_anim.sort_reveal_t += (1.0 - self.local_anim.sort_reveal_t) * k_sort;
            if (1.0 - self.local_anim.sort_reveal_t).abs() < 0.004 {
                self.local_anim.sort_reveal_t = 1.0;
            }
        }

        let k_search = 1.0 - (-18.0 * dt_c).exp();
        self.local_anim.search_focus_t +=
            (search_focus_target - self.local_anim.search_focus_t) * k_search;
        if (search_focus_target - self.local_anim.search_focus_t).abs() < 0.004 {
            self.local_anim.search_focus_t = search_focus_target;
        }
        if self.local_anim.search_w_init {
            self.local_anim.search_w +=
                (self.local_anim.search_w_target - self.local_anim.search_w) * k_search;
            if (self.local_anim.search_w_target - self.local_anim.search_w).abs() < 0.35 {
                self.local_anim.search_w = self.local_anim.search_w_target;
            }
        }

        if self.local_anim.tab_pill_init {
            let k_tab = 1.0 - (-18.0 * dt_c).exp();
            self.local_anim.tab_pill_x +=
                (self.local_anim.tab_pill_target_x - self.local_anim.tab_pill_x) * k_tab;
            self.local_anim.tab_pill_w +=
                (self.local_anim.tab_pill_target_w - self.local_anim.tab_pill_w) * k_tab;
            if (self.local_anim.tab_pill_target_x - self.local_anim.tab_pill_x).abs() < 0.35 {
                self.local_anim.tab_pill_x = self.local_anim.tab_pill_target_x;
            }
            if (self.local_anim.tab_pill_target_w - self.local_anim.tab_pill_w).abs() < 0.35 {
                self.local_anim.tab_pill_w = self.local_anim.tab_pill_target_w;
            }
        }
    }

    #[inline]
    pub(in crate::app_ui) fn is_local_anim_active(&self) -> bool {
        if self.settings.reduce_motion {
            return false;
        }
        let batch_target = if self.local_batch.active { 1.0f32 } else { 0.0f32 };
        let more_target = if self.local_more_menu_open { 1.0f32 } else { 0.0f32 };
        let search_focus_target = if self.local_filter_focused { 1.0f32 } else { 0.0f32 };
        (self.local_anim.batch_t - batch_target).abs() > 0.004
            || (self.local_anim.more_popover_t - more_target).abs() > 0.004
            || self.local_anim.sort_reveal_t < 0.996
            || (self.local_anim.search_focus_t - search_focus_target).abs() > 0.004
            || (self.local_anim.search_w_init
                && (self.local_anim.search_w - self.local_anim.search_w_target).abs() > 0.35)
            || (self.local_anim.tab_pill_init
                && ((self.local_anim.tab_pill_x - self.local_anim.tab_pill_target_x).abs() > 0.35
                    || (self.local_anim.tab_pill_w - self.local_anim.tab_pill_target_w).abs()
                        > 0.35))
    }

    pub(in crate::app_ui) fn handle_local_cycle_sort_column(&mut self, col: LocalMusicSortColumn) {
        let next = self.local_sort_mode.cycle_column(col);
        self.handle_local_set_sort_mode(next);
    }

    pub(in crate::app_ui) fn handle_local_set_sort_mode(&mut self, mode: LocalMusicSortMode) {
        if self.local_sort_mode != mode {
            self.local_sort_mode = mode;
            self.local_more_menu_open = false;
            self.local_batch.playlist_menu_open = false;
            self.local_anim.sort_reveal_t = if self.settings.reduce_motion {
                1.0
            } else {
                0.0
            };
        }
    }

    pub(in crate::app_ui) fn handle_local_enter_batch_mode(&mut self) {
        self.local_more_menu_open = false;
        self.local_filter_focused = false;
        self.local_batch.active = true;
        self.local_batch.selected_ids.clear();
        self.local_batch.playlist_menu_open = false;
        if self.settings.reduce_motion {
            self.local_anim.batch_t = 1.0;
            self.local_anim.more_popover_t = 0.0;
        }
    }

    pub(in crate::app_ui) fn handle_local_exit_batch_mode(&mut self) {
        self.local_batch.active = false;
        self.local_batch.selected_ids.clear();
        self.local_batch.playlist_menu_open = false;
        if self.settings.reduce_motion {
            self.local_anim.batch_t = 0.0;
        }
    }

    pub(in crate::app_ui) fn handle_local_batch_toggle_track(&mut self, track_id: String) {
        if !self.local_batch.active {
            return;
        }
        self.local_batch.playlist_menu_open = false;
        if !self.local_batch.selected_ids.remove(&track_id) {
            self.local_batch.selected_ids.insert(track_id);
        }
    }

    pub(in crate::app_ui) fn handle_local_batch_toggle_select_all(&mut self) {
        if !self.local_batch.active {
            return;
        }
        self.local_batch.playlist_menu_open = false;
        let visible = self.current_local_visible_tracks_arc();
        if visible.is_empty() {
            return;
        }
        let all_selected = visible
            .iter()
            .all(|t| self.local_batch.selected_ids.contains(&t.id));
        if all_selected {
            for t in visible.iter() {
                self.local_batch.selected_ids.remove(&t.id);
            }
        } else {
            for t in visible.iter() {
                self.local_batch.selected_ids.insert(t.id.clone());
            }
        }
    }

    /// Collects selected tracks in the exact current visible sorted order (falling back to
    /// `local_songs` order for any selected tracks currently outside a split-view group).
    pub(in crate::app_ui) fn local_batch_selected_tracks(&self) -> Vec<AgentTrackInput> {
        if self.local_batch.selected_ids.is_empty() {
            return Vec::new();
        }
        let visible = self.current_local_visible_tracks_arc();
        let mut out: Vec<AgentTrackInput> = Vec::with_capacity(self.local_batch.selected_ids.len());
        let mut seen: HashSet<String> = HashSet::with_capacity(self.local_batch.selected_ids.len());
        for t in visible.iter() {
            if self.local_batch.selected_ids.contains(&t.id) && seen.insert(t.id.clone()) {
                out.push(t.clone());
            }
        }
        if out.len() < self.local_batch.selected_ids.len() {
            for t in &self.local_songs {
                if self.local_batch.selected_ids.contains(&t.id) && seen.insert(t.id.clone()) {
                    out.push(t.clone());
                }
            }
        }
        out
    }

    pub(in crate::app_ui) fn handle_local_batch_play_selected(&mut self) {
        let selected = self.local_batch_selected_tracks();
        if selected.is_empty() {
            self.set_banner("请先选择要播放的本地歌曲".to_string(), false);
            return;
        }
        let count = selected.len();
        self.handle_local_exit_batch_mode();
        self.play_tracks_async_for_backend(selected, 0, None, Some(PlaybackBackend::Local));
        self.set_banner(format!("开始播放已选的 {count} 首本地歌曲"), false);
    }

    pub(in crate::app_ui) fn handle_local_batch_queue_next_selected(&mut self) {
        let selected = self.local_batch_selected_tracks();
        if selected.is_empty() {
            self.set_banner("请先选择要加入下一首播放的歌曲".to_string(), false);
            return;
        }
        let count = selected.len();
        self.lyrics_queue_version = self.lyrics_queue_version.wrapping_add(1);
        let playing_be = self.effective_playing_backend();
        if self.smtc.title.is_empty() {
            self.handle_local_exit_batch_mode();
            self.play_tracks_async_for_backend(selected, 0, None, Some(PlaybackBackend::Local));
            self.set_banner(format!("已开始播放 {count} 首歌曲"), false);
            return;
        }
        if !self.hybrid_queue_active && playing_be == PlaybackBackend::Local {
            let mut inserted_any = false;
            for tr in selected.iter().rev() {
                if native_player::insert_next_in_queue(tr.clone()) {
                    inserted_any = true;
                }
            }
            if !inserted_any {
                for tr in selected.into_iter().rev() {
                    self.play_next_queue.push_front(tr);
                }
                self.play_next_queue_ver = self.play_next_queue_ver.wrapping_add(1);
            }
        } else {
            for tr in selected.into_iter().rev() {
                self.play_next_queue.push_front(tr);
            }
            self.play_next_queue_ver = self.play_next_queue_ver.wrapping_add(1);
        }
        self.handle_local_exit_batch_mode();
        self.set_banner(format!("已将 {count} 首歌曲加入下一首播放"), false);
    }

    pub(in crate::app_ui) fn local_batch_available_playlists(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for pl in &self.sidebar_playlists {
            if !pl.id.is_empty() && seen.insert(pl.id.clone()) {
                out.push((pl.id.clone(), pl.title.clone()));
            }
        }
        for pl in &self.local_playlists {
            if !pl.id.is_empty() && seen.insert(pl.id.clone()) {
                out.push((pl.id.clone(), pl.title.clone()));
            }
        }
        out
    }

    pub(in crate::app_ui) fn handle_local_batch_toggle_playlist_menu(&mut self) {
        if !self.local_batch.active {
            return;
        }
        let selected = self.local_batch_selected_tracks();
        if selected.is_empty() {
            self.local_batch.playlist_menu_open = false;
            self.set_banner("请先选择要加入歌单的歌曲".to_string(), false);
            return;
        }
        let playlists = self.local_batch_available_playlists();
        if playlists.is_empty() {
            // No playlists available yet: cleanly enqueue to local playback queue
            self.handle_local_batch_add_to_playlist(None, "播放队列".to_string());
        } else {
            self.local_batch.playlist_menu_open = !self.local_batch.playlist_menu_open;
        }
    }

    pub(in crate::app_ui) fn handle_local_batch_add_to_playlist(
        &mut self,
        playlist_id: Option<String>,
        playlist_name: String,
    ) {
        self.local_batch.playlist_menu_open = false;
        let selected = self.local_batch_selected_tracks();
        if selected.is_empty() {
            self.set_banner("请先选择歌曲".to_string(), false);
            return;
        }
        let count = selected.len();
        if let Some(pid) = playlist_id.filter(|id| !id.trim().is_empty()) {
            let can_write_remote = !pid.starts_with("local:")
                && self.settings.playback_backend != PlaybackBackend::Local;
            if can_write_remote {
                for tr in selected {
                    self.handle_action_add_track_to_playlist(pid.clone(), playlist_name.clone(), tr);
                }
                self.handle_local_exit_batch_mode();
                self.set_banner(
                    format!("已将 {count} 首歌曲加入歌单「{playlist_name}」"),
                    false,
                );
                return;
            }
        }
        for tr in selected {
            self.play_next_queue.push_back(tr);
        }
        self.play_next_queue_ver = self.play_next_queue_ver.wrapping_add(1);
        self.lyrics_queue_version = self.lyrics_queue_version.wrapping_add(1);
        self.handle_local_exit_batch_mode();
        self.set_banner(format!("已将 {count} 首歌曲加入播放队列"), false);
    }

    pub(in crate::app_ui) fn handle_local_batch_remove_selected(&mut self) {
        if !self.local_batch.active {
            return;
        }
        self.local_batch.playlist_menu_open = false;
        if self.local_batch.selected_ids.is_empty() {
            self.set_banner("请先选择要从列表中移除的歌曲".to_string(), false);
            return;
        }
        let remove_ids = std::mem::take(&mut self.local_batch.selected_ids);
        let before = self.local_songs.len();
        self.local_songs.retain(|t| !remove_ids.contains(&t.id));
        let removed = before.saturating_sub(self.local_songs.len());
        for id in &remove_ids {
            self.local_track_file_sizes.remove(id);
            self.local_track_folder_paths.remove(id);
        }
        if removed > 0 {
            self.local_lib_rev = self.local_lib_rev.wrapping_add(1);
            self.clear_page_mem_cache();
        }
        if self.local_songs.is_empty() {
            self.handle_local_exit_batch_mode();
        }
        self.set_banner(format!("已从列表中移除 {removed} 首歌曲"), false);
    }

    pub(in crate::app_ui) fn build_local_folder_picker_modal_state(
        &self,
    ) -> LocalFolderPickerModalState {
        let standard_dirs = detect_windows_standard_music_dirs();
        let entries = build_local_folder_modal_entries(&self.settings.local_sources, &standard_dirs);
        LocalFolderPickerModalState {
            entries,
            scroll_y: 0.0,
            max_scroll_y: 0.0,
            list_rect: RectF::default(),
        }
    }

    pub(in crate::app_ui) fn upsert_folder_modal_entry(
        modal: &mut LocalFolderPickerModalState,
        raw_path: &str,
    ) {
        let norm = normalize_folder_display_path(raw_path);
        if norm.is_empty() {
            return;
        }
        let key = norm.to_lowercase();
        if let Some(existing) = modal
            .entries
            .iter_mut()
            .find(|e| normalize_folder_display_path(&e.path).to_lowercase() == key)
        {
            existing.checked = true;
        } else {
            modal.entries.push(LocalFolderModalEntry {
                label: norm.clone(),
                path: norm,
                checked: true,
                is_standard: false,
                existing_source_id: None,
            });
        }
    }

    pub(in crate::app_ui) fn apply_local_folder_modal_entries(
        sources: &mut Vec<LocalNasSource>,
        entries: &[LocalFolderModalEntry],
    ) -> bool {
        apply_local_folder_modal_entries(sources, entries)
    }
}

impl AppUi {
    pub(in crate::app_ui) fn draw_library_songs_page(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        mut y: f32,
        w: f32,
    ) -> f32 {
        let songs_hdr = match self.settings.playback_backend {
            PlaybackBackend::NetEase => {
                if self.netease_account.logged_in {
                    "网易云 · 我喜欢的音乐"
                } else {
                    "网易云 · 热门单曲"
                }
            }
            PlaybackBackend::QQMusic => {
                if self.qq_account.logged_in {
                    "QQ 音乐 · 我喜欢的音乐"
                } else {
                    "QQ 音乐 · 巅峰热歌"
                }
            }
            PlaybackBackend::KuGou => {
                if self.kugou_account.logged_in {
                    "酷狗 · 我喜欢的音乐"
                } else {
                    "酷狗 · TOP500 热歌"
                }
            }
            PlaybackBackend::Local => "本地与 NAS 歌曲",
            PlaybackBackend::Bilibili => "B 站音频列表",
            PlaybackBackend::Spotify => "Spotify · 已点赞的歌曲",
            _ => "资料库歌曲",
        };
        let is_am_browse = self.settings.playback_backend.is_apple_music();
        let pending_sync_cnt = self.pending_am_sync_count();
        let reserved_right = if is_am_browse {
            if self.am_sync_running {
                412.0
            } else if pending_sync_cnt > 0 {
                328.0
            } else {
                172.0
            }
        } else {
            0.0
        };
        let hdr_w = (w - reserved_right).max(140.0);
        r.draw_text(
            songs_hdr,
            RectF::new(x0, y, hdr_w, 38.0),
            28.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        if is_am_browse {
            let up_btn = RectF::new(x0 + w - 160.0, y + 4.0, 160.0, 30.0);
            let up_hov = up_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                up_btn,
                15.0,
                if self.local_am_upload_running {
                    GlassBtnVariant::Tinted(Theme::signal_amber())
                } else {
                    GlassBtnVariant::Regular
                },
                up_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            let up_fg = if self.local_am_upload_running {
                Color::rgb(255, 255, 255)
            } else {
                Theme::text_primary()
            };
            r.draw_icon(
                SfIcon::UploadCloud,
                RectF::new(up_btn.x + 11.0, up_btn.y + 7.5, 15.0, 15.0),
                up_fg,
            );
            r.draw_text(
                if self.local_am_upload_running {
                    "上传转码中..."
                } else {
                    "上传本地音频 (实验性)"
                },
                RectF::new(up_btn.x + 28.0, up_btn.y, up_btn.w - 34.0, up_btn.h),
                12.0,
                500,
                up_fg,
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: up_btn,
                action: UiAction::UploadLocalFilesToAmLibrary,
            });

            let mut left_x = up_btn.x;
            if self.am_sync_running && w >= 480.0 {
                let cancel_w = 84.0;
                let cancel_btn = RectF::new(left_x - cancel_w - 8.0, y + 4.0, cancel_w, 30.0);
                let cancel_hov = cancel_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
                r.draw_liquid_glass_button(
                    cancel_btn,
                    15.0,
                    GlassBtnVariant::Tinted(Theme::accent()),
                    cancel_hov,
                    self.mouse_down,
                    self.mouse_pos,
                    self.glass_off(),
                );
                r.draw_text(
                    "取消同步",
                    cancel_btn,
                    12.0,
                    600,
                    Color::rgb(255, 255, 255),
                    TextAlign::Center,
                    true,
                    false,
                );
                self.hit_regions.push(HitRegion {
                    rect: cancel_btn,
                    action: UiAction::CancelAmLibrarySync,
                });
                left_x = cancel_btn.x;
            }

            if (pending_sync_cnt > 0 || self.am_sync_running) && left_x - x0 >= 280.0 {
                let sync_w = if self.am_sync_running { 132.0 } else { 148.0 };
                let sync_btn = RectF::new(left_x - sync_w - 8.0, y + 4.0, sync_w, 30.0);
                let sync_hov = sync_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
                r.draw_liquid_glass_button(
                    sync_btn,
                    15.0,
                    if self.am_sync_running {
                        GlassBtnVariant::Tinted(Theme::signal_amber())
                    } else {
                        GlassBtnVariant::Tinted(Theme::accent())
                    },
                    sync_hov,
                    self.mouse_down,
                    self.mouse_pos,
                    self.glass_off(),
                );
                let sync_lbl = if self.am_sync_running {
                    "同步验证中...".to_string()
                } else {
                    format!("同步资料库 ({pending_sync_cnt})")
                };
                r.draw_text(
                    &sync_lbl,
                    sync_btn,
                    12.2,
                    600,
                    Color::rgb(255, 255, 255),
                    TextAlign::Center,
                    true,
                    false,
                );
                self.hit_regions.push(HitRegion {
                    rect: sync_btn,
                    action: UiAction::SyncAmLibraryAndVerify { playlist_id: None },
                });
            }
        }
        y += 48.0;

        let songs = self.lib_songs_with_hybrid_arc();
        if self.settings.playback_backend.is_apple_music()
            && self.settings.user_token.is_empty()
            && songs.is_empty()
        {
            self.alpha_index.visible = false;
            return self.draw_connect_account_prompt(r, x0, y, w);
        }

        if songs.is_empty() {
            self.alpha_index.visible = false;
            if self.is_showing_loading_skeleton() || self.local_scanning {
                return self.draw_skeleton_track_rows(r, x0, y, w, 10);
            }
            if self.settings.playback_backend == PlaybackBackend::Local
                && self.settings.local_sources.is_empty()
            {
                return self.draw_local_nas_empty_prompt(r, x0, y, w);
            }
            if self.settings.playback_backend == PlaybackBackend::Spotify
                && self.settings.spotify_token.trim().is_empty()
                && !spotify_api::has_saved_session()
            {
                return self.draw_spotify_empty_prompt(r, x0, y, w);
            }
            r.draw_text(
                "暂无内容",
                RectF::new(x0, y + 20.0, w, 28.0),
                14.5,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
            return y + 80.0;
        }

        self.draw_alpha_grouped_songs_body(r, x0, y, w, &songs, 48.0)
    }

    pub(in crate::app_ui) fn draw_local_music_page(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        top_y: f32,
        w: f32,
        view_bottom: f32,
    ) -> f32 {
        self.local_filter_rect = RectF::default();
        self.local_master_rect = RectF::default();
        self.local_more_btn_rect = RectF::default();
        self.local_batch.playlist_btn_rect = RectF::default();

        let allow_hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H
            && self.local_folder_modal.is_none()
            && !self.local_more_menu_open
            && !self.local_batch.playlist_menu_open;
        let is_compact = w < 660.0;
        let active_tab = self.local_music_tab();
        let total_songs = self.local_songs.len();
        let matched_covers = self.local_matched_cover_count();
        let has_library = total_songs > 0
            || !self.local_albums.is_empty()
            || !self.local_folders.is_empty()
            || !self.local_playlists.is_empty();
        let glass_off = self.glass_off();

        // ====================================================================
        // 1. Header Row: Bold "本地音乐" + "共 N 首" (+ scan/match status) | Liquid Glass "选择目录 ›"
        // ====================================================================
        let header_y = top_y;
        let header_h = 34.0f32;

        // Right Liquid Glass pill: `选择目录 ›`
        let pick_dir_lbl = "选择目录 ›";
        let pick_dir_tr = i18n::translate_ui_text(pick_dir_lbl);
        let pick_dir_w = (r
            .measure_single_line_text_width(pick_dir_tr.as_ref(), 12.6, 500)
            .ceil()
            + 38.0)
            .clamp(94.0, 200.0);
        let pick_dir_r = RectF::new(x0 + w - pick_dir_w, header_y + 3.0, pick_dir_w, 28.0);
        let pick_dir_hov = allow_hov && pick_dir_r.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            pick_dir_r,
            14.0,
            GlassBtnVariant::Subtle,
            pick_dir_hov,
            self.mouse_down && pick_dir_hov,
            self.mouse_pos,
            glass_off,
        );
        r.draw_icon(
            SfIcon::Folder,
            RectF::new(pick_dir_r.x + 11.0, pick_dir_r.y + 7.5, 13.0, 13.0),
            if pick_dir_hov {
                Theme::accent()
            } else {
                Theme::text_secondary()
            },
        );
        r.draw_text(
            pick_dir_lbl,
            RectF::new(
                pick_dir_r.x + 27.0,
                pick_dir_r.y,
                (pick_dir_r.w - 35.0).max(20.0),
                pick_dir_r.h,
            ),
            12.6,
            500,
            if pick_dir_hov {
                Theme::accent()
            } else {
                Theme::text_primary()
            },
            TextAlign::Left,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: pick_dir_r,
            action: UiAction::OpenLocalFolderPickerModal,
        });

        // Left bold title `本地音乐`
        let title_tr = i18n::translate_ui_text("本地音乐");
        let measured_title_w = r
            .measure_single_line_text_width(title_tr.as_ref(), 24.0, 700)
            .ceil();
        let max_title_w = (pick_dir_r.x - x0 - 16.0).max(96.0);
        let title_w = (measured_title_w + 4.0).min(max_title_w);
        r.draw_text(
            "本地音乐",
            RectF::new(x0, header_y, title_w, header_h),
            24.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );

        // Muted track count `共 N 首` + scan/match status (zero "实时监听" wording)
        let meta_x = x0 + title_w + 12.0;
        let meta_avail_w = (pick_dir_r.x - meta_x - 12.0).max(0.0);
        if meta_avail_w >= 48.0 {
            let matching_active = self.local_scanning
                || self.local_cover_match_running
                || self.local_viewport_cover_inflight;
            let count_txt = format!("共 {total_songs} 首");
            let mut cursor_x = meta_x;
            let count_tr = i18n::translate_ui_text(&count_txt);
            let count_w = (r
                .measure_single_line_text_width(count_tr.as_ref(), 12.8, 500)
                .ceil()
                + 4.0)
                .min(meta_avail_w);
            r.draw_text(
                &count_txt,
                RectF::new(cursor_x, header_y + 5.0, count_w, 26.0),
                12.8,
                500,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
            cursor_x += count_w + 6.0;

            let rem_w = (pick_dir_r.x - cursor_x - 10.0).max(0.0);
            if rem_w >= 64.0 {
                if matching_active {
                    let spin_cx = cursor_x + 7.0;
                    let spin_cy = header_y + 18.0;
                    r.draw_loading_spinner(
                        spin_cx,
                        spin_cy,
                        5.2,
                        self.spinner_phase,
                        Theme::accent(),
                    );
                    let prog_txt = if self.local_scanning {
                        "正在扫描...".to_string()
                    } else if matched_covers > 0 {
                        format!("· 已匹配 {matched_covers} 首")
                    } else {
                        "· 正在匹配封面...".to_string()
                    };
                    r.draw_text(
                        &prog_txt,
                        RectF::new(
                            cursor_x + 17.0,
                            header_y + 5.0,
                            (rem_w - 17.0).max(20.0),
                            26.0,
                        ),
                        12.2,
                        400,
                        Theme::text_muted(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                } else if total_songs > 0 && matched_covers > 0 && matched_covers < total_songs {
                    let match_txt = format!("· 已匹配 {matched_covers} 首");
                    r.draw_text(
                        &match_txt,
                        RectF::new(cursor_x, header_y + 5.0, rem_w, 26.0),
                        12.2,
                        400,
                        Theme::text_muted(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                }
            }
        }

        // ====================================================================
        // 2. Action Toolbar Row (Smoothly morphs between Normal & Batch Mode)
        // ====================================================================
        let toolbar_base_y = header_y + 44.0;
        let btn_h = 34.0f32;
        let batch_t = self.local_anim.batch_t.clamp(0.0, 1.0);
        let body_top: f32;

        if self.local_batch.active {
            // Subtle vertical settle on toolbar morph into Batch Operations mode
            let morph_dy = (1.0 - batch_t) * 5.0;
            let bar_y = toolbar_base_y + morph_dy;
            let b_h = 32.0f32;
            let visible_tracks = self.current_local_visible_tracks_arc();
            let visible_total = visible_tracks.len();
            let sel_cnt = self.local_batch.selected_ids.len();
            let all_visible_selected = visible_total > 0
                && visible_tracks
                    .iter()
                    .all(|t| self.local_batch.selected_ids.contains(&t.id));
            let has_sel = sel_cnt > 0;
            let white_fg = Color::rgb(255, 255, 255);

            // Left cluster: [播放] [下一首播放] [加入歌单] [从列表中移除]
            let left_specs: [(SfIcon, &str, UiAction, bool, bool); 4] = [
                (
                    SfIcon::Play,
                    "播放",
                    UiAction::LocalBatchPlaySelected,
                    true,
                    false,
                ),
                (
                    SfIcon::Next,
                    "下一首播放",
                    UiAction::LocalBatchQueueNextSelected,
                    false,
                    false,
                ),
                (
                    SfIcon::PlaylistGrid,
                    "加入歌单",
                    UiAction::LocalBatchTogglePlaylistMenu,
                    false,
                    false,
                ),
                (
                    SfIcon::Trash,
                    "从列表中移除",
                    UiAction::LocalBatchRemoveSelected,
                    false,
                    true,
                ),
            ];
            let mut bx = x0;
            for (icon, lbl, act, is_primary, is_danger) in left_specs {
                let tr = i18n::translate_ui_text(lbl);
                let bw = (r
                    .measure_single_line_text_width(tr.as_ref(), 12.6, if is_primary { 600 } else { 500 })
                    .ceil()
                    + 42.0)
                    .clamp(72.0, 160.0);
                let br = RectF::new(bx, bar_y, bw, b_h);
                if matches!(act, UiAction::LocalBatchTogglePlaylistMenu) {
                    self.local_batch.playlist_btn_rect = br;
                }
                let is_pl_open = matches!(act, UiAction::LocalBatchTogglePlaylistMenu)
                    && self.local_batch.playlist_menu_open;
                let hov = (allow_hov || is_pl_open) && br.contains(self.mouse_pos.0, self.mouse_pos.1);
                let variant = if is_pl_open || (is_primary && has_sel) {
                    GlassBtnVariant::Tinted(Theme::accent())
                } else if has_sel {
                    GlassBtnVariant::Regular
                } else {
                    GlassBtnVariant::Subtle
                };
                r.draw_liquid_glass_button(
                    br,
                    b_h * 0.5,
                    variant,
                    hov && has_sel,
                    self.mouse_down && hov && has_sel,
                    self.mouse_pos,
                    glass_off,
                );
                let fg = if is_pl_open || (is_primary && has_sel) {
                    white_fg
                } else if !has_sel {
                    Theme::text_muted()
                } else if is_danger && hov {
                    Theme::accent()
                } else {
                    Theme::text_primary()
                };
                let ic_col = if is_pl_open || (is_primary && has_sel) {
                    white_fg
                } else if !has_sel {
                    Theme::text_muted()
                } else if is_danger && hov {
                    Theme::accent()
                } else {
                    Theme::text_secondary()
                };
                r.draw_icon(
                    icon,
                    RectF::new(br.x + 12.0, br.y + (b_h - 13.5) * 0.5, 13.5, 13.5),
                    ic_col,
                );
                r.draw_text(
                    lbl,
                    RectF::new(br.x + 29.0, br.y, (br.w - 37.0).max(20.0), br.h),
                    12.6,
                    if is_primary { 600 } else { 500 },
                    fg,
                    TextAlign::Left,
                    true,
                    false,
                );
                self.hit_regions.push(HitRegion {
                    rect: br,
                    action: act,
                });
                bx = br.right() + 8.0;
            }
            let left_end = bx - 8.0;

            // Right cluster: [已选 K 首] [全选 / 取消全选] [完成]
            let done_lbl = "完成";
            let done_tr = i18n::translate_ui_text(done_lbl);
            let done_w = (r
                .measure_single_line_text_width(done_tr.as_ref(), 12.8, 600)
                .ceil()
                + 30.0)
                .clamp(66.0, 110.0);

            let sel_all_lbl = if all_visible_selected {
                "取消全选"
            } else {
                "全选"
            };
            let sel_all_tr = i18n::translate_ui_text(sel_all_lbl);
            let sel_all_w = (r
                .measure_single_line_text_width(sel_all_tr.as_ref(), 12.6, 500)
                .ceil()
                + 28.0)
                .clamp(68.0, 118.0);

            let badge_txt = format!("已选 {sel_cnt} 首");
            let badge_tr = i18n::translate_ui_text(&badge_txt);
            let badge_w = (r
                .measure_single_line_text_width(badge_tr.as_ref(), 12.2, 600)
                .ceil()
                + 22.0)
                .clamp(68.0, 132.0);

            let right_total = badge_w + 8.0 + sel_all_w + 8.0 + done_w;
            let single_row = left_end + 12.0 + right_total <= x0 + w;
            let right_y = if single_row { bar_y } else { bar_y + 40.0 };

            let done_r = RectF::new(x0 + w - done_w, right_y, done_w, b_h);
            let sel_all_r = RectF::new(done_r.x - 8.0 - sel_all_w, right_y, sel_all_w, b_h);
            let badge_r = RectF::new(sel_all_r.x - 8.0 - badge_w, right_y + 2.0, badge_w, b_h - 4.0);

            // Selection count badge (`已选 K 首`)
            r.fill_rounded_rect(
                badge_r,
                badge_r.h * 0.5,
                if has_sel {
                    Theme::accent().with_alpha(if Theme::is_light() { 0.12 } else { 0.18 })
                } else {
                    Theme::ink(0.05)
                },
            );
            r.stroke_rounded_rect(
                badge_r,
                badge_r.h * 0.5,
                if has_sel {
                    Theme::accent().with_alpha(0.32)
                } else {
                    Theme::separator()
                },
                0.9,
            );
            r.draw_text(
                &badge_txt,
                badge_r,
                12.0,
                600,
                if has_sel {
                    Theme::accent()
                } else {
                    Theme::text_secondary()
                },
                TextAlign::Center,
                true,
                false,
            );

            // Select All / Deselect All glass pill
            let sel_all_hov = allow_hov && sel_all_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                sel_all_r,
                b_h * 0.5,
                GlassBtnVariant::Regular,
                sel_all_hov,
                self.mouse_down && sel_all_hov,
                self.mouse_pos,
                glass_off,
            );
            r.draw_text(
                sel_all_lbl,
                sel_all_r,
                12.6,
                500,
                Theme::text_primary(),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: sel_all_r,
                action: UiAction::LocalBatchToggleSelectAll,
            });

            // Done (`完成`) prominent Liquid Glass pill
            let done_hov = allow_hov && done_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                done_r,
                b_h * 0.5,
                GlassBtnVariant::ProminentLight,
                done_hov,
                self.mouse_down && done_hov,
                self.mouse_pos,
                glass_off,
            );
            r.draw_text(
                done_lbl,
                done_r,
                12.8,
                600,
                Theme::hero_play_fg(),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: done_r,
                action: UiAction::ExitLocalBatchMode,
            });

            body_top = right_y + b_h + 14.0;
        } else {
            // Normal Action Toolbar Row (subtle upward settle when exiting batch mode):
            // Left:  [▶ 播放全部] (↻) (•••)
            // Right: [🔍 搜索]  [默认 | 歌手 | 专辑 | 文件夹]
            let toolbar_y = toolbar_base_y - batch_t * 5.0;
            let mut lx = x0;

            // 1. Primary accent-tinted Liquid Glass pill: `▶ 播放全部`
            let play_lbl = "播放全部";
            let play_tr = i18n::translate_ui_text(play_lbl);
            let play_w = (r
                .measure_single_line_text_width(play_tr.as_ref(), 13.0, 600)
                .ceil()
                + 46.0)
                .clamp(100.0, 172.0);
            let play_r = RectF::new(lx, toolbar_y, play_w, btn_h);
            let play_hov = allow_hov && play_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            let white_fg = Color::rgb(255, 255, 255);
            r.draw_liquid_glass_button(
                play_r,
                btn_h * 0.5,
                GlassBtnVariant::Tinted(Theme::accent()),
                play_hov,
                self.mouse_down && play_hov,
                self.mouse_pos,
                glass_off,
            );
            r.draw_icon(
                SfIcon::Play,
                RectF::new(play_r.x + 15.5, play_r.y + (btn_h - 13.0) * 0.5, 13.0, 13.0),
                white_fg,
            );
            r.draw_text(
                play_lbl,
                RectF::new(play_r.x + 33.0, play_r.y, play_r.w - 42.0, play_r.h),
                13.0,
                600,
                white_fg,
                TextAlign::Left,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: play_r,
                action: UiAction::PlayLocalVisibleTracks { index: 0 },
            });
            lx = play_r.right() + 8.0;

            // 2. Circular Refresh / Rescan Liquid Glass button (`↻`)
            let ref_r = RectF::new(lx, toolbar_y, btn_h, btn_h);
            let ref_hov = allow_hov && ref_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                ref_r,
                btn_h * 0.5,
                GlassBtnVariant::Regular,
                ref_hov,
                self.mouse_down && ref_hov,
                self.mouse_pos,
                glass_off,
            );
            if self.local_scanning {
                r.draw_loading_spinner(
                    ref_r.center_x(),
                    ref_r.center_y(),
                    6.2,
                    self.spinner_phase,
                    Theme::signal_amber(),
                );
            } else {
                r.draw_icon(
                    SfIcon::Refresh,
                    RectF::new(ref_r.x + 9.5, ref_r.y + 9.5, 15.0, 15.0),
                    if ref_hov {
                        Theme::text_primary()
                    } else {
                        Theme::text_secondary()
                    },
                );
            }
            self.hit_regions.push(HitRegion {
                rect: ref_r,
                action: UiAction::RescanLocalMedia,
            });
            lx = ref_r.right() + 8.0;

            // 3. Circular `•••` More Liquid Glass button
            let more_r = RectF::new(lx, toolbar_y, btn_h, btn_h);
            self.local_more_btn_rect = more_r;
            let more_hov = (allow_hov || self.local_more_menu_open)
                && more_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                more_r,
                btn_h * 0.5,
                if self.local_more_menu_open {
                    GlassBtnVariant::Tinted(Theme::accent())
                } else {
                    GlassBtnVariant::Regular
                },
                more_hov,
                self.mouse_down && more_hov,
                self.mouse_pos,
                glass_off,
            );
            r.draw_icon(
                SfIcon::MoreDots,
                RectF::new(more_r.x + 9.5, more_r.y + 9.5, 15.0, 15.0),
                if self.local_more_menu_open {
                    white_fg
                } else if more_hov {
                    Theme::text_primary()
                } else {
                    Theme::text_secondary()
                },
            );
            self.hit_regions.push(HitRegion {
                rect: more_r,
                action: UiAction::ToggleLocalMoreMenu,
            });
            let left_cluster_end = more_r.right();

            // Measure 4-Tab Switcher (`默认` | `歌手` | `专辑` | `文件夹`)
            let tab_specs: [(&str, LocalMusicTab); 4] = [
                ("默认", LocalMusicTab::Default),
                ("歌手", LocalMusicTab::Artists),
                ("专辑", LocalMusicTab::Albums),
                ("文件夹", LocalMusicTab::Folders),
            ];
            let mut tab_widths = [0.0f32; 4];
            let mut tabs_total_w = 8.0f32;
            for (i, (lbl, _)) in tab_specs.iter().enumerate() {
                let tr = i18n::translate_ui_text(lbl);
                let tw_i = (r
                    .measure_single_line_text_width(tr.as_ref(), 12.6, 600)
                    .ceil()
                    + 22.0)
                    .clamp(48.0, 96.0);
                tab_widths[i] = tw_i;
                tabs_total_w += tw_i;
            }

            let has_q = !self.local_filter_query.is_empty();
            let query_text_w = if has_q {
                r.measure_single_line_text_width(&self.local_filter_query, 12.4, 500)
            } else {
                0.0
            };
            // Base row-wrap decision on idle width so clicking or typing never jumps the pill to row 2.
            let right_needed = tabs_total_w + 10.0 + LOCAL_SEARCH_IDLE_W;
            let single_row_right = !is_compact && (left_cluster_end + 14.0 + right_needed <= x0 + w);

            let (right_y, search_r, tabs_r) = if single_row_right {
                let t_rect = RectF::new(x0 + w - tabs_total_w, toolbar_y, tabs_total_w, btn_h);
                let max_sw = (t_rect.x - left_cluster_end - 22.0).max(96.0);
                let target_sw = compute_local_search_target_width(
                    self.local_filter_focused,
                    has_q,
                    query_text_w,
                    max_sw,
                );
                self.local_anim.search_w_target = target_sw;
                if !self.local_anim.search_w_init || self.settings.reduce_motion {
                    self.local_anim.search_w = target_sw;
                    self.local_anim.search_w_init = true;
                } else if self.local_anim.search_w > max_sw {
                    self.local_anim.search_w = max_sw;
                }
                let sw = self.local_anim.search_w.clamp(96.0f32.min(max_sw), max_sw);
                let s_rect = RectF::new(t_rect.x - 10.0 - sw, toolbar_y, sw, btn_h);
                (toolbar_y, s_rect, t_rect)
            } else {
                let row2_y = toolbar_y + 42.0;
                let t_w = tabs_total_w.min(w);
                let t_rect = RectF::new(x0 + w - t_w, row2_y, t_w, btn_h);
                let sw = (t_rect.x - x0 - 10.0).max(96.0);
                self.local_anim.search_w_target = sw;
                self.local_anim.search_w = sw;
                self.local_anim.search_w_init = true;
                let s_rect = RectF::new(x0, row2_y, sw, btn_h);
                (row2_y, s_rect, t_rect)
            };

            // 4. Auto-growing Liquid Glass search pill (`🔍 搜索`) with smooth focus morph
            self.local_filter_rect = search_r;
            let focus_t = self.local_anim.search_focus_t.clamp(0.0, 1.0);
            let filter_hov = allow_hov && search_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                search_r,
                btn_h * 0.5,
                GlassBtnVariant::Subtle,
                filter_hov,
                false,
                self.mouse_pos,
                glass_off,
            );
            if focus_t > 0.01 {
                let reg_fill = Theme::glass_regular_fill();
                let tint_a = (reg_fill.a * 0.45 * focus_t).clamp(0.0, 0.28);
                if tint_a > 0.004 {
                    r.fill_rounded_rect(
                        search_r.inset(0.5, 0.5),
                        (btn_h * 0.5 - 0.5).max(1.0),
                        reg_fill.with_alpha(tint_a),
                    );
                }
                r.stroke_rounded_rect(
                    search_r,
                    btn_h * 0.5,
                    Theme::accent().with_alpha(0.75 * focus_t),
                    1.0 + 0.35 * focus_t,
                );
            }
            r.draw_icon(
                SfIcon::Search,
                RectF::new(search_r.x + 12.0, search_r.y + (btn_h - 13.0) * 0.5, 13.0, 13.0),
                Theme::text_muted().lerp(Theme::text_primary(), focus_t),
            );
            let inner_r = RectF::new(
                search_r.x + 30.0,
                search_r.y,
                (search_r.w - if has_q { 60.0 } else { 40.0 }).max(24.0),
                search_r.h,
            );
            if !has_q {
                let ph_a = 1.0 - focus_t;
                if ph_a > 0.02 {
                    let muted = Theme::text_muted();
                    r.draw_text(
                        "搜索",
                        inner_r,
                        12.4,
                        400,
                        muted.with_alpha(muted.a * ph_a),
                        TextAlign::Left,
                        true,
                        false,
                    );
                }
                if focus_t > 0.02 {
                    let fg = Theme::text_primary();
                    r.draw_text_raw(
                        "|",
                        inner_r,
                        12.4,
                        400,
                        fg.with_alpha(fg.a * focus_t),
                        TextAlign::Left,
                        true,
                        false,
                    );
                }
            } else if self.local_filter_focused {
                let filter_txt = format!("{}|", self.local_filter_query);
                let full_w = r.measure_single_line_text_width(&filter_txt, 12.4, 500);
                if full_w > inner_r.w - 1.0 {
                    // Clip leading overflow inside inner_r so DirectWrite keeps the typed tail and caret visible.
                    let overflow = (full_w - (inner_r.w - 2.0)).max(0.0);
                    r.push_clip(inner_r);
                    r.draw_text_raw(
                        &filter_txt,
                        RectF::new(inner_r.x - overflow, inner_r.y, full_w + 10.0, inner_r.h),
                        12.4,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.pop_clip();
                } else {
                    r.draw_text_raw(
                        &filter_txt,
                        inner_r,
                        12.4,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                }
            } else {
                r.draw_text_raw(
                    &self.local_filter_query,
                    inner_r,
                    12.4,
                    500,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
            }
            self.hit_regions.push(HitRegion {
                rect: search_r,
                action: UiAction::FocusLocalFilter,
            });
            if has_q {
                let clr_r = RectF::new(search_r.right() - 29.0, search_r.y + 4.0, 26.0, 26.0);
                let clr_hov = allow_hov && clr_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                let clr_hov_t =
                    self.eval_hover_alpha(fnv1a_hover_key("loc_btn", "clr_filter"), clr_hov);
                if clr_hov_t > 0.005 {
                    let rh = Theme::row_hover();
                    r.fill_rounded_rect(clr_r, 13.0, rh.with_alpha(rh.a * clr_hov_t));
                }
                r.draw_text(
                    "×",
                    clr_r,
                    14.0,
                    600,
                    Theme::text_secondary().lerp(Theme::text_primary(), clr_hov_t),
                    TextAlign::Center,
                    true,
                    false,
                );
                self.hit_regions.push(HitRegion {
                    rect: clr_r,
                    action: UiAction::ClearLocalFilter,
                });
            }

            // 5. 4-Tab Liquid Glass Segmented Pill (`默认` | `歌手` | `专辑` | `文件夹`)
            //    with smooth sliding glass capsule indicator
            r.draw_liquid_glass_button(
                tabs_r,
                btn_h * 0.5,
                GlassBtnVariant::Subtle,
                false,
                false,
                self.mouse_pos,
                glass_off,
            );
            let tab_scale = if tabs_total_w > 8.0 {
                ((tabs_r.w - 8.0) / (tabs_total_w - 8.0)).min(1.0)
            } else {
                1.0
            };
            let mut seg_rects = [RectF::default(); 4];
            let mut active_seg_idx = 0usize;
            let mut tx_tab = tabs_r.x + 4.0;
            for (i, (_, tab_val)) in tab_specs.iter().enumerate() {
                let seg_w = (tab_widths[i] * tab_scale).max(36.0);
                seg_rects[i] = RectF::new(tx_tab, tabs_r.y + 3.0, seg_w, tabs_r.h - 6.0);
                if active_tab == *tab_val {
                    active_seg_idx = i;
                }
                tx_tab += seg_w;
            }
            let target_seg = seg_rects[active_seg_idx];
            let target_rel_x = target_seg.x - tabs_r.x;
            self.local_anim.tab_pill_target_x = target_rel_x;
            self.local_anim.tab_pill_target_w = target_seg.w;
            if !self.local_anim.tab_pill_init || self.settings.reduce_motion {
                self.local_anim.tab_pill_x = target_rel_x;
                self.local_anim.tab_pill_w = target_seg.w;
                self.local_anim.tab_pill_init = true;
            }
            let thumb_r = RectF::new(
                tabs_r.x + self.local_anim.tab_pill_x,
                tabs_r.y + 3.0,
                self.local_anim.tab_pill_w.max(24.0),
                tabs_r.h - 6.0,
            );
            let thumb_hov = allow_hov && thumb_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                thumb_r,
                thumb_r.h * 0.5,
                GlassBtnVariant::Regular,
                thumb_hov,
                self.mouse_down && thumb_hov,
                self.mouse_pos,
                glass_off,
            );
            r.stroke_rounded_rect(
                thumb_r,
                thumb_r.h * 0.5,
                Theme::accent().with_alpha(if Theme::is_light() { 0.28 } else { 0.36 }),
                1.0,
            );

            for (i, (lbl, tab_val)) in tab_specs.iter().enumerate() {
                let seg_r = seg_rects[i];
                let is_sel = i == active_seg_idx;
                let seg_hov = allow_hov && seg_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                let seg_hov_t = self.eval_hover_alpha(
                    fnv1a_hover_key("loc_seg", lbl) ^ (i as u64),
                    !is_sel && seg_hov,
                );
                if !is_sel && seg_hov_t > 0.005 {
                    let rh = Theme::row_hover();
                    r.fill_rounded_rect(seg_r, seg_r.h * 0.5, rh.with_alpha(rh.a * seg_hov_t));
                }
                r.draw_text(
                    lbl,
                    seg_r.inset(2.0, 0.0),
                    12.5,
                    if is_sel { 600 } else { 500 },
                    if is_sel {
                        Theme::accent()
                    } else {
                        Theme::text_secondary().lerp(Theme::text_primary(), seg_hov_t)
                    },
                    TextAlign::Center,
                    true,
                    false,
                );
                self.hit_regions.push(HitRegion {
                    rect: seg_r,
                    action: UiAction::SetLocalMusicTab(*tab_val),
                });
            }

            body_top = right_y + btn_h + 14.0;
        }

        // ====================================================================
        // 3. Body Content: Empty / Scanning / Default Table / Split Secondary Views
        // ====================================================================
        if !has_library {
            let body_clip = RectF::new(
                x0 - 8.0,
                body_top,
                w + 16.0,
                (view_bottom - body_top).max(60.0),
            );
            r.push_clip(body_clip);
            let out_y = if self.local_scanning {
                self.draw_skeleton_track_rows(r, x0, body_top - self.scroll_y, w, 10)
            } else {
                self.draw_local_nas_empty_prompt(r, x0, body_top - self.scroll_y, w)
            };
            r.pop_clip();
            return out_y;
        }

        match active_tab {
            LocalMusicTab::Default => {
                let songs = self.current_local_visible_tracks_arc();
                if songs.is_empty() {
                    return self.draw_local_filtered_empty(
                        r,
                        x0,
                        body_top,
                        w,
                        "未找到匹配的本地歌曲",
                    );
                }
                self.draw_local_track_table(r, x0, body_top, w, view_bottom, &songs, allow_hov)
            }
            LocalMusicTab::Artists | LocalMusicTab::Albums | LocalMusicTab::Folders => {
                let groups = self.local_groups_for_tab_arc(active_tab);
                if groups.is_empty() {
                    let msg = match active_tab {
                        LocalMusicTab::Artists => "未找到匹配的本地歌手",
                        LocalMusicTab::Albums => "未找到匹配的本地专辑",
                        LocalMusicTab::Folders => "未找到匹配的本地文件夹",
                        LocalMusicTab::Default => "未找到匹配的本地歌曲",
                    };
                    return self.draw_local_filtered_empty(r, x0, body_top, w, msg);
                }
                let sel_idx = self
                    .selected_local_group_index(active_tab, &groups)
                    .unwrap_or(0);
                let ideal_master_w = if active_tab == LocalMusicTab::Folders {
                    240.0f32
                } else {
                    220.0f32
                };
                let master_w = if w < 720.0 {
                    (w * 0.33).clamp(156.0, ideal_master_w)
                } else {
                    ideal_master_w
                };
                let split_h = (view_bottom - body_top).max(120.0);
                let master_clip = RectF::new(x0 - 4.0, body_top, master_w + 8.0, split_h);
                self.local_master_rect = RectF::new(x0 - 4.0, body_top, master_w + 12.0, split_h);

                // Left scrollable master list
                let item_h = if active_tab == LocalMusicTab::Folders {
                    54.0f32
                } else {
                    56.0f32
                };
                let item_stride = item_h + 4.0;
                let master_total_h = (groups.len() as f32) * item_stride + 116.0;
                self.local_master_max_scroll_y = (master_total_h - split_h).max(0.0);
                if self.local_master_scroll_target_y > self.local_master_max_scroll_y {
                    self.local_master_scroll_target_y = self.local_master_max_scroll_y;
                }
                if self.local_master_scroll_y > self.local_master_max_scroll_y {
                    self.local_master_scroll_y = self.local_master_max_scroll_y;
                }

                r.push_clip(master_clip);
                let list_top_y = body_top + 2.0 - self.local_master_scroll_y;
                let start_i = (((body_top - list_top_y - item_stride) / item_stride).floor()
                    as isize)
                    .clamp(0, groups.len() as isize) as usize;
                let end_i = (((view_bottom - list_top_y + item_stride) / item_stride).ceil()
                    as isize)
                    .clamp(start_i as isize, groups.len() as isize) as usize;

                for idx in start_i..end_i {
                    let grp = &groups[idx];
                    let iy = list_top_y + (idx as f32) * item_stride;
                    let item_r = RectF::new(x0, iy, master_w - 6.0, item_h);
                    if item_r.bottom() < body_top || item_r.y > view_bottom {
                        continue;
                    }
                    let is_sel = idx == sel_idx;
                    let is_hov = allow_hov
                        && master_clip.contains(self.mouse_pos.0, self.mouse_pos.1)
                        && item_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let item_hov_t = self.eval_hover_alpha(
                        fnv1a_hover_key("loc_mst", &grp.key) ^ (idx as u64),
                        !is_sel && is_hov,
                    );

                    if is_sel {
                        r.fill_rounded_rect(item_r, 10.0, Theme::row_active());
                        r.stroke_rounded_rect(
                            item_r,
                            10.0,
                            Theme::accent().with_alpha(0.32),
                            1.0,
                        );
                    } else if item_hov_t > 0.005 {
                        let rh = Theme::row_hover();
                        r.fill_rounded_rect(item_r, 10.0, rh.with_alpha(rh.a * item_hov_t));
                    }

                    let text_x = match active_tab {
                        LocalMusicTab::Artists => {
                            let av_sz = 38.0f32;
                            let av_r = RectF::new(
                                item_r.x + 8.0,
                                item_r.center_y() - av_sz * 0.5,
                                av_sz,
                                av_sz,
                            );
                            let mut drew_art = false;
                            if let Some(ref u) = grp.artwork_url {
                                self.request_artwork_sized(r, u, false, 160);
                                drew_art =
                                    r.draw_rounded_artwork(u, false, av_r, av_sz * 0.5, 1.0);
                            }
                            if !drew_art {
                                r.fill_circle(
                                    av_r.center_x(),
                                    av_r.center_y(),
                                    av_sz * 0.5,
                                    if is_sel {
                                        Theme::accent().with_alpha(0.22)
                                    } else {
                                        Theme::bg_tertiary()
                                    },
                                );
                                let init = first_avatar_initial(&grp.label);
                                r.draw_text(
                                    &init,
                                    av_r,
                                    14.5,
                                    700,
                                    if is_sel {
                                        Theme::accent()
                                    } else {
                                        Theme::text_secondary()
                                    },
                                    TextAlign::Center,
                                    true,
                                    false,
                                );
                            }
                            r.stroke_rounded_rect(av_r, av_sz * 0.5, Theme::separator(), 0.85);
                            av_r.right() + 10.0
                        }
                        LocalMusicTab::Albums => {
                            let cv_sz = 40.0f32;
                            let cv_r = RectF::new(
                                item_r.x + 8.0,
                                item_r.center_y() - cv_sz * 0.5,
                                cv_sz,
                                cv_sz,
                            );
                            let mut drew_art = false;
                            if let Some(ref u) = grp.artwork_url {
                                self.request_artwork_sized(r, u, false, 160);
                                drew_art = r.draw_rounded_artwork(u, false, cv_r, 7.5, 1.0);
                            }
                            if !drew_art {
                                r.fill_rounded_rect(cv_r, 7.5, Theme::bg_tertiary());
                                r.draw_icon(
                                    SfIcon::Albums,
                                    cv_r.inset(11.0, 11.0),
                                    Theme::text_muted(),
                                );
                            }
                            r.stroke_rounded_rect(cv_r, 7.5, Theme::separator(), 0.85);
                            cv_r.right() + 10.0
                        }
                        LocalMusicTab::Folders => {
                            let ic_sz = 32.0f32;
                            let ic_r = RectF::new(
                                item_r.x + 8.0,
                                item_r.center_y() - ic_sz * 0.5,
                                ic_sz,
                                ic_sz,
                            );
                            r.fill_rounded_rect(
                                ic_r,
                                8.0,
                                if is_sel {
                                    Theme::accent().with_alpha(0.16)
                                } else {
                                    Theme::bg_tertiary()
                                },
                            );
                            r.draw_icon(
                                SfIcon::Folder,
                                ic_r.inset(8.0, 8.0),
                                if is_sel {
                                    Theme::accent()
                                } else {
                                    Theme::text_secondary()
                                },
                            );
                            ic_r.right() + 10.0
                        }
                        LocalMusicTab::Default => item_r.x + 10.0,
                    };

                    let text_w = (item_r.right() - text_x - 8.0).max(40.0);
                    let display_label = if active_tab == LocalMusicTab::Folders {
                        format_folder_path_to_fit(
                            r,
                            &grp.label,
                            text_w,
                            13.0,
                            if is_sel { 600 } else { 500 },
                        )
                    } else {
                        grp.label.clone()
                    };
                    r.draw_text(
                        &display_label,
                        RectF::new(text_x, item_r.y + 8.0, text_w, 20.0),
                        13.0,
                        if is_sel { 600 } else { 500 },
                        if is_sel {
                            Theme::accent()
                        } else {
                            Theme::text_primary()
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let cnt_sub = format!("{} 首", grp.track_count);
                    r.draw_text(
                        &cnt_sub,
                        RectF::new(text_x, item_r.y + 29.0, text_w, 17.0),
                        11.6,
                        400,
                        Theme::text_muted(),
                        TextAlign::Left,
                        true,
                        false,
                    );

                    if let Some(hit_r) = intersect_rect(item_r, master_clip) {
                        self.hit_regions.push(HitRegion {
                            rect: hit_r,
                            action: UiAction::SelectLocalMasterGroup {
                                tab: active_tab,
                                key: grp.key.clone(),
                            },
                        });
                    }
                }

                // Subtle thin scrollbar for left master column when overflowed
                if self.local_master_max_scroll_y > 0.5 {
                    let track_top = body_top + 4.0;
                    let track_h = (split_h - 18.0).max(24.0);
                    let thumb_ratio = (split_h / master_total_h.max(1.0)).clamp(0.10, 0.92);
                    let thumb_h = (track_h * thumb_ratio).max(24.0);
                    let scroll_frac =
                        (self.local_master_scroll_y / self.local_master_max_scroll_y).clamp(0.0, 1.0);
                    let thumb_y = track_top + (track_h - thumb_h) * scroll_frac;
                    r.fill_rounded_rect(
                        RectF::new(x0 + master_w - 2.0, thumb_y, 3.0, thumb_h),
                        1.5,
                        Theme::text_muted().with_alpha(0.42),
                    );
                }
                r.pop_clip();

                // Vertical hairline divider between left master list and right detail pane
                let split_x = x0 + master_w + 8.0;
                r.draw_line(
                    split_x,
                    body_top,
                    split_x,
                    (view_bottom - 14.0).max(body_top + 10.0),
                    Theme::separator(),
                    1.0,
                );

                // Right detail pane: selected group's tracks (sorted consistently via cache!)
                let detail_x = split_x + 16.0;
                let detail_w = (x0 + w - detail_x).max(200.0);
                let selected_tracks = self.current_local_visible_tracks_arc();
                self.draw_local_track_table(
                    r,
                    detail_x,
                    body_top,
                    detail_w,
                    view_bottom,
                    &selected_tracks,
                    allow_hov,
                )
            }
        }
    }

    fn draw_local_filtered_empty(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y0: f32,
        w: f32,
        msg: &str,
    ) -> f32 {
        r.draw_text(
            msg,
            RectF::new(x0, y0 + 24.0, w, 26.0),
            14.2,
            500,
            Theme::text_secondary(),
            TextAlign::Left,
            true,
            false,
        );
        if !self.local_filter_query.trim().is_empty() {
            let clr_r = RectF::new(x0, y0 + 58.0, 98.0, 32.0);
            let hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H
                && clr_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                clr_r,
                16.0,
                GlassBtnVariant::Regular,
                hov,
                self.mouse_down && hov,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                "清除筛选",
                clr_r,
                12.4,
                500,
                Theme::text_primary(),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: clr_r,
                action: UiAction::ClearLocalFilter,
            });
            return y0 + 106.0;
        }
        y0 + 80.0
    }

    /// Helper: renders a crisp rounded checkbox (unchecked, checked, or indeterminate partial dash).
    fn draw_local_checkbox(
        r: &mut D2DRenderer,
        rect: RectF,
        checked: bool,
        partial: bool,
        hovered: bool,
    ) {
        let rad = 5.5f32;
        if checked || partial {
            r.fill_rounded_rect(rect, rad, Theme::accent());
            if checked {
                r.draw_icon(SfIcon::Check, rect.inset(3.2, 3.2), Color::rgb(255, 255, 255));
            } else {
                let dash = RectF::new(
                    rect.center_x() - 4.5,
                    rect.center_y() - 1.0,
                    9.0,
                    2.0,
                );
                r.fill_rounded_rect(dash, 1.0, Color::rgb(255, 255, 255));
            }
        } else {
            r.fill_rounded_rect(rect, rad, Theme::ink(if hovered { 0.10 } else { 0.04 }));
            r.stroke_rounded_rect(
                rect,
                rad,
                if hovered {
                    Theme::accent().with_alpha(0.85)
                } else {
                    Theme::text_muted().with_alpha(0.58)
                },
                1.25,
            );
        }
    }

    /// Shared `# | 标题 | 专辑 | 时长 | 大小` track table with interactive column sorting
    /// and Batch Operations checkboxes, shared across `默认`, `歌手`, `专辑`, and `文件夹`.
    #[allow(clippy::too_many_arguments)]
    fn draw_local_track_table(
        &mut self,
        r: &mut D2DRenderer,
        tx0: f32,
        table_top: f32,
        tw: f32,
        view_bottom: f32,
        tracks: &[AgentTrackInput],
        allow_hov: bool,
    ) -> f32 {
        let hdr_h = 32.0f32;
        let col_num_x = tx0;
        let col_num_w = 38.0f32;
        let dots_w = 28.0f32;
        let col_size_w = 72.0f32;
        let col_dur_w = 58.0f32;
        let col_dots_x = tx0 + tw - dots_w;
        let col_size_x = col_dots_x - col_size_w - 6.0;
        let col_dur_x = col_size_x - col_dur_w - 10.0;
        let col_title_x = col_num_x + col_num_w + 8.0;
        let show_album_col = tw >= 450.0;
        let avail_mid = (col_dur_x - col_title_x - 12.0).max(120.0);
        let (col_title_w, col_album_x, col_album_w) = if show_album_col {
            let album_w = (avail_mid * 0.34).clamp(108.0, 260.0);
            let title_w = (avail_mid - album_w - 16.0).max(132.0);
            (title_w, col_title_x + title_w + 16.0, album_w)
        } else {
            (avail_mid, col_dur_x, 0.0)
        };

        let in_batch = self.local_batch.active;
        let visible_selected_count = if in_batch {
            tracks
                .iter()
                .filter(|t| self.local_batch.selected_ids.contains(&t.id))
                .count()
        } else {
            0
        };

        // Column 1 header: `#` in Normal mode, Select-All checkbox in Batch mode
        let hdr_num_r = RectF::new(col_num_x, table_top, col_num_w, hdr_h);
        if in_batch {
            let cb_sz = 18.0f32;
            let cb_r = RectF::new(
                hdr_num_r.center_x() - cb_sz * 0.5,
                hdr_num_r.center_y() - cb_sz * 0.5,
                cb_sz,
                cb_sz,
            );
            let cb_hov = allow_hov && hdr_num_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            let all_sel = !tracks.is_empty() && visible_selected_count == tracks.len();
            let partial_sel = visible_selected_count > 0 && !all_sel;
            Self::draw_local_checkbox(r, cb_r, all_sel, partial_sel, cb_hov);
            self.hit_regions.push(HitRegion {
                rect: hdr_num_r,
                action: UiAction::LocalBatchToggleSelectAll,
            });
        } else {
            r.draw_text(
                "#",
                hdr_num_r,
                12.0,
                500,
                Theme::text_muted(),
                TextAlign::Center,
                true,
                false,
            );
        }

        // Helper for clickable sortable column headers with compact indicator (`标题 ↑` / `歌手 ↓` etc.)
        let sort_mode = self.local_sort_mode;
        let mut draw_sortable_hdr = |col: LocalMusicSortColumn,
                                     col_rect: RectF,
                                     align: TextAlign,
                                     hit_regions: &mut Vec<HitRegion>| {
            let (base_lbl, arrow_opt) = sort_mode.column_header_parts(col);
            let base_tr = i18n::translate_ui_text(base_lbl);
            let display = match arrow_opt {
                Some(arr) => format!("{base_tr} {arr}"),
                None => base_tr.into_owned(),
            };
            let is_active = arrow_opt.is_some();
            let text_w = r
                .measure_single_line_text_width(&display, 12.0, if is_active { 600 } else { 500 })
                .ceil();
            let pill_w = (text_w + 14.0).min(col_rect.w);
            let pill_x = match align {
                TextAlign::Right => col_rect.right() - pill_w,
                TextAlign::Center => col_rect.center_x() - pill_w * 0.5,
                TextAlign::Left => col_rect.x - 5.0,
            };
            let hit_r = RectF::new(pill_x, col_rect.y + 3.0, pill_w, col_rect.h - 6.0);
            let hov = allow_hov && hit_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            if is_active {
                r.fill_rounded_rect(
                    hit_r,
                    6.5,
                    Theme::accent().with_alpha(if hov { 0.16 } else { 0.10 }),
                );
            } else if hov {
                r.fill_rounded_rect(hit_r, 6.5, Theme::row_hover());
            }
            let text_r = match align {
                TextAlign::Left => RectF::new(hit_r.x + 6.0, hit_r.y, (hit_r.w - 10.0).max(16.0), hit_r.h),
                TextAlign::Right => RectF::new(hit_r.x + 4.0, hit_r.y, (hit_r.w - 10.0).max(16.0), hit_r.h),
                TextAlign::Center => hit_r,
            };
            r.draw_text(
                &display,
                text_r,
                12.0,
                if is_active { 600 } else { 500 },
                if is_active {
                    Theme::accent()
                } else if hov {
                    Theme::text_primary()
                } else {
                    Theme::text_muted()
                },
                align,
                true,
                false,
            );
            hit_regions.push(HitRegion {
                rect: hit_r,
                action: UiAction::CycleLocalSortColumn(col),
            });
        };

        let mut hdr_hits: Vec<HitRegion> = Vec::with_capacity(4);
        draw_sortable_hdr(
            LocalMusicSortColumn::Title,
            RectF::new(col_title_x, table_top, col_title_w, hdr_h),
            TextAlign::Left,
            &mut hdr_hits,
        );
        if show_album_col {
            draw_sortable_hdr(
                LocalMusicSortColumn::Album,
                RectF::new(col_album_x, table_top, col_album_w, hdr_h),
                TextAlign::Left,
                &mut hdr_hits,
            );
        }
        draw_sortable_hdr(
            LocalMusicSortColumn::Duration,
            RectF::new(col_dur_x, table_top, col_dur_w, hdr_h),
            TextAlign::Right,
            &mut hdr_hits,
        );
        draw_sortable_hdr(
            LocalMusicSortColumn::Size,
            RectF::new(col_size_x, table_top, col_size_w, hdr_h),
            TextAlign::Right,
            &mut hdr_hits,
        );
        self.hit_regions.extend(hdr_hits);

        r.draw_line(
            tx0,
            table_top + hdr_h,
            tx0 + tw,
            table_top + hdr_h,
            Theme::separator(),
            1.0,
        );

        let rows_clip_top = table_top + hdr_h + 1.0;
        let rows_clip = RectF::new(
            tx0 - 6.0,
            rows_clip_top,
            tw + 12.0,
            (view_bottom - rows_clip_top).max(60.0),
        );
        let row_h = Theme::TRACK_ROW_HEIGHT;

        // Subtle sort-change reorder settle offset (instant when `reduce_motion` is true)
        let sort_t = self.local_anim.sort_reveal_t.clamp(0.0, 1.0);
        let sort_ease = 1.0 - (1.0 - sort_t).powi(3);
        let sort_dy = (1.0 - sort_ease) * 6.5;

        let rows_start_y = rows_clip_top + 4.0 + sort_dy - self.scroll_y;
        let total = tracks.len();
        let pre_top = rows_clip_top - 360.0;
        let pre_bot = view_bottom + 540.0;

        let start_idx = if total == 0 {
            0
        } else {
            (((pre_top - rows_start_y) / row_h).floor() as isize).clamp(0, total as isize) as usize
        };
        let end_idx = if total == 0 {
            0
        } else {
            ((((pre_bot - rows_start_y) / row_h).ceil() as isize) + 1)
                .clamp(start_idx as isize, total as isize) as usize
        };

        let bars5 = self.eq_bars_smooth;
        let is_playing_now = self.smtc.status == "Playing";
        let in_rows_clip = rows_clip.contains(self.mouse_pos.0, self.mouse_pos.1);

        r.push_clip(rows_clip);
        for idx in start_idx..end_idx {
            let tr = &tracks[idx];
            let ry = rows_start_y + (idx as f32) * row_h;

            if ry + row_h >= pre_top && ry <= pre_bot {
                if let Some(ref u) = tr.artwork_url {
                    self.request_artwork_sized(r, u, false, 160);
                }
            }
            if ry + row_h < rows_clip_top || ry > view_bottom {
                continue;
            }
            if tr.artwork_url.is_none() {
                self.enqueue_viewport_coverless_local_track(tr);
            }

            let row = RectF::new(tx0 - 4.0, ry + 1.0, tw + 8.0, row_h - 2.0);
            let eff_id = tr.effective_adam_id_str();
            let is_cur = self
                .smtc
                .adam_id
                .as_deref()
                .is_some_and(|a| !a.is_empty() && (a == eff_id || a == tr.id));
            if is_cur {
                self.last_visible_playing_row_rect = Some(row);
            }
            let is_row_loading = self.playback_loading
                && self
                    .playback_loading_track_id
                    .as_deref()
                    .is_some_and(|tid| !tid.is_empty() && (tid == eff_id || tid == tr.id));
            let is_hov =
                allow_hov && in_rows_clip && row.contains(self.mouse_pos.0, self.mouse_pos.1);
            let is_batch_sel = in_batch && self.local_batch.selected_ids.contains(&tr.id);
            let dots = RectF::new(col_dots_x, ry + (row_h - 28.0) * 0.5, 28.0, 28.0);
            if !in_batch {
                self.maybe_record_live_track_ctx_anchor(tr, dots);
            }
            let dots_hov = !in_batch
                && allow_hov
                && in_rows_clip
                && dots.contains(self.mouse_pos.0, self.mouse_pos.1);

            let hov_key = fnv1a_hover_key("loc_tbl_row", &tr.id) ^ (idx as u64);
            let hov_t = self.eval_hover_alpha(hov_key, is_hov);

            if is_batch_sel {
                r.fill_rounded_rect(
                    row,
                    10.0,
                    Theme::accent().with_alpha(if Theme::is_light() { 0.085 } else { 0.13 }),
                );
                r.stroke_rounded_rect(
                    row,
                    10.0,
                    Theme::accent().with_alpha(0.24),
                    0.9,
                );
            } else if is_cur || is_row_loading {
                r.fill_rounded_rect(row, 10.0, Theme::row_active());
            } else if hov_t > 0.01 {
                r.fill_rounded_rect(
                    row,
                    10.0,
                    Theme::row_hover().with_alpha(Theme::row_hover().a * hov_t),
                );
            }

            // Column 1: Batch rounded checkbox OR `#` (zero-padded 01, 02... / hover play / live EQ / spinner)
            let num_r = RectF::new(col_num_x, ry, col_num_w, row_h);
            if in_batch {
                let cb_sz = 18.0f32;
                let cb_r = RectF::new(
                    num_r.center_x() - cb_sz * 0.5,
                    num_r.center_y() - cb_sz * 0.5,
                    cb_sz,
                    cb_sz,
                );
                Self::draw_local_checkbox(r, cb_r, is_batch_sel, false, is_hov);
            } else if is_row_loading {
                r.draw_loading_spinner(
                    num_r.center_x(),
                    num_r.center_y(),
                    6.0,
                    self.spinner_phase,
                    Theme::accent(),
                );
            } else if is_cur {
                let eq_r = RectF::new(
                    num_r.center_x() - 8.5,
                    num_r.center_y() - 7.5,
                    17.0,
                    15.0,
                );
                r.draw_live_equalizer_bars(eq_r, Theme::accent(), &bars5, is_playing_now);
            } else {
                let play_t = if dots_hov { 0.0 } else { hov_t };
                if play_t < 0.995 {
                    let idx_str = format!("{:02}", idx + 1);
                    let num_col = Theme::text_muted();
                    r.draw_mono_text(
                        &idx_str,
                        num_r,
                        12.4,
                        500,
                        num_col.with_alpha(num_col.a * (1.0 - play_t)),
                        TextAlign::Center,
                        true,
                    );
                }
                if play_t > 0.005 {
                    r.draw_icon(
                        SfIcon::Play,
                        RectF::new(num_r.center_x() - 6.0, num_r.center_y() - 6.5, 13.0, 13.0),
                        Theme::accent().with_alpha(play_t),
                    );
                }
            }

            // Column 2: `标题` (40x40 squircle cover + Title line + Lossless/Hi-Res badge & Artist line)
            let thumb_sz = 40.0f32;
            let thumb = RectF::new(col_title_x, ry + (row_h - thumb_sz) * 0.5, thumb_sz, thumb_sz);
            let mut drew_art = false;
            if let Some(ref u) = tr.artwork_url {
                if !u.is_empty() {
                    drew_art = r.draw_rounded_artwork(u, false, thumb, 7.5, 1.0);
                }
            }
            if !drew_art {
                r.fill_rounded_rect(thumb, 7.5, Theme::bg_tertiary());
                r.draw_icon(
                    SfIcon::MusicNote,
                    thumb.inset(11.0, 11.0),
                    Theme::text_muted(),
                );
            }
            r.stroke_rounded_rect(thumb, 7.5, Theme::separator(), 0.8);

            let meta_x = thumb.right() + 11.0;
            let meta_w = (col_title_x + col_title_w - meta_x).max(48.0);
            r.draw_text(
                &tr.name,
                RectF::new(meta_x, ry + 7.5, meta_w, 20.0),
                13.6,
                if is_cur || is_row_loading || is_batch_sel {
                    600
                } else {
                    500
                },
                if is_cur || is_row_loading {
                    Theme::accent()
                } else {
                    Theme::text_primary()
                },
                TextAlign::Left,
                true,
                false,
            );

            // Second line: optional Hi-Res / SQ lossless badge + artist name
            let has_hires = tr.audio_traits.iter().any(|t| t == "hi-res-lossless");
            let has_lossless = has_hires || tr.audio_traits.iter().any(|t| t == "lossless");
            let mut artist_x = meta_x;
            if has_lossless && meta_w >= 86.0 {
                if has_hires {
                    let badge_r = RectF::new(artist_x, ry + 30.5, 56.0, 15.0);
                    r.draw_hires_badge(badge_r, false, Theme::text_secondary());
                    artist_x = badge_r.right() + 6.0;
                } else {
                    let badge_col = Theme::accent();
                    let badge_r = RectF::new(artist_x, ry + 31.0, 24.0, 15.0);
                    r.fill_rounded_rect(badge_r, 3.8, badge_col.with_alpha(0.14));
                    r.stroke_rounded_rect(badge_r, 3.8, badge_col.with_alpha(0.52), 0.85);
                    r.draw_text(
                        "SQ",
                        badge_r,
                        9.4,
                        700,
                        badge_col,
                        TextAlign::Center,
                        true,
                        false,
                    );
                    artist_x = badge_r.right() + 6.0;
                }
            }
            let artist_w = (col_title_x + col_title_w - artist_x).max(24.0);
            let artist_lbl = if tr.artist_name.trim().is_empty() {
                "未知艺人"
            } else {
                tr.artist_name.as_str()
            };
            r.draw_text(
                artist_lbl,
                RectF::new(artist_x, ry + 29.0, artist_w, 18.0),
                12.0,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );

            // Column 3: `专辑`
            if show_album_col {
                let alb_lbl = if tr.album_name.trim().is_empty() {
                    "未知专辑"
                } else {
                    tr.album_name.as_str()
                };
                r.draw_text(
                    alb_lbl,
                    RectF::new(col_album_x, ry, col_album_w, row_h),
                    12.6,
                    400,
                    Theme::text_secondary(),
                    TextAlign::Left,
                    true,
                    false,
                );
            }

            // Column 4: `时长`
            r.draw_mono_text(
                &format_dur(tr.duration_sec),
                RectF::new(col_dur_x, ry, col_dur_w, row_h),
                12.5,
                400,
                Theme::text_muted(),
                TextAlign::Right,
                true,
            );

            // Column 5: `大小`
            let size_bytes = self.local_track_file_size_bytes(&tr.id);
            let size_txt = format_local_file_size(size_bytes);
            r.draw_mono_text(
                &size_txt,
                RectF::new(col_size_x, ry, col_size_w, row_h),
                12.5,
                400,
                Theme::text_muted(),
                TextAlign::Right,
                true,
            );

            // Row overflow `•••` context menu button (hidden in batch mode)
            if !in_batch {
                let dots_hov_t =
                    self.eval_hover_alpha(hov_key ^ 0x444F_5453_u64, dots_hov);
                if dots_hov_t > 0.005 {
                    r.draw_liquid_glass_button_alpha(
                        dots,
                        14.0,
                        GlassBtnVariant::Subtle,
                        dots_hov,
                        self.mouse_down && dots_hov,
                        self.mouse_pos,
                        self.glass_off(),
                        dots_hov_t,
                    );
                }
                let icon_a = if is_cur { 1.0 } else { hov_t.max(dots_hov_t) };
                if icon_a > 0.005 {
                    r.draw_icon(
                        SfIcon::MoreDots,
                        dots.inset(6.5, 6.5),
                        Theme::text_muted()
                            .lerp(Theme::text_primary(), dots_hov_t)
                            .with_alpha(icon_a),
                    );
                }
            }

            // Row separator
            r.draw_line(
                col_title_x,
                ry + row_h,
                tx0 + tw,
                ry + row_h,
                Theme::separator(),
                0.85,
            );

            // Intersect hit regions strictly with `rows_clip` so scrolled-out rows never intercept clicks
            if in_batch {
                if let Some(hit_r) = intersect_rect(row, rows_clip) {
                    self.hit_regions.push(HitRegion {
                        rect: hit_r,
                        action: UiAction::LocalBatchToggleTrack(tr.id.clone()),
                    });
                }
            } else {
                let play_hit_raw =
                    RectF::new(row.x, row.y, (col_dots_x - row.x).max(20.0), row.h);
                if let Some(hit_r) = intersect_rect(play_hit_raw, rows_clip) {
                    self.hit_regions.push(HitRegion {
                        rect: hit_r,
                        action: UiAction::PlayLocalVisibleTracks { index: idx },
                    });
                }
                if let Some(dots_hit) = intersect_rect(dots, rows_clip) {
                    self.hit_regions.push(HitRegion {
                        rect: dots_hit,
                        action: UiAction::OpenLocalVisibleTrackContextMenu {
                            index: idx,
                            anchor: dots,
                        },
                    });
                }
            }
        }
        r.pop_clip();

        rows_start_y + (total as f32) * row_h
    }

    /// Renders the `•••` toolbar overflow Liquid Glass popover above page content (`render_loop.rs`).
    pub(in crate::app_ui) fn draw_local_more_menu_popover(
        &mut self,
        r: &mut D2DRenderer,
        win_rect: RectF,
    ) {
        let is_closing = !self.local_more_menu_open;
        let open_t = if self.settings.reduce_motion {
            if is_closing { 0.0 } else { 1.0 }
        } else {
            self.local_anim.more_popover_t.clamp(0.0, 1.0)
        };
        if open_t <= 0.012 || self.route != PageRoute::LocalMusic {
            self.local_more_menu_rect = RectF::default();
            return;
        }
        if !is_closing {
            // Full-window transparent click-away catcher behind menu
            self.hit_regions.push(HitRegion {
                rect: win_rect,
                action: UiAction::CloseLocalMoreMenu,
            });
        }

        // Primary reference-video actions first (`选择本地音乐目录`, `批量操作`), followed by
        // subtle divider + quick local media utilities.
        let primary_items: [(SfIcon, &str, UiAction); 2] = [
            (
                SfIcon::Folder,
                "选择本地音乐目录",
                UiAction::OpenLocalFolderPickerModal,
            ),
            (SfIcon::Check, "批量操作", UiAction::EnterLocalBatchMode),
        ];
        let secondary_items: [(SfIcon, &str, UiAction); 2] = [
            (SfIcon::Plus, "添加音频文件", UiAction::PickLocalAudioFiles),
            (
                SfIcon::Sparkles,
                "批量匹配封面与歌词",
                UiAction::BatchMatchLocalMetadata,
            ),
        ];

        let mut max_lbl_w = 148.0f32;
        for (_, lbl, _) in primary_items.iter().chain(secondary_items.iter()) {
            let tr = i18n::translate_ui_text(lbl);
            let lw = r
                .measure_single_line_text_width(tr.as_ref(), 13.0, 500)
                .ceil();
            if lw > max_lbl_w {
                max_lbl_w = lw;
            }
        }
        let menu_w = (max_lbl_w + 54.0).clamp(208.0, 300.0);
        let item_h = 36.0f32;
        let pad = 6.0f32;
        let sep_h = 9.0f32;
        let menu_h = pad * 2.0 + 4.0 * item_h + sep_h;

        let anchor = if self.local_more_btn_rect.w > 0.0 {
            self.local_more_btn_rect
        } else {
            RectF::new(win_rect.x + 300.0, 108.0, 34.0, 34.0)
        };
        let mx = anchor.x.clamp(
            win_rect.x + 12.0,
            (win_rect.right() - menu_w - 12.0).max(win_rect.x + 12.0),
        );
        let my = (anchor.bottom() + 6.0)
            .min((win_rect.bottom() - menu_h - 12.0).max(win_rect.y + 12.0));
        let menu_r = RectF::new(mx, my, menu_w, menu_h);
        self.local_more_menu_rect = menu_r;

        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: menu_r,
                action: UiAction::SwallowClick,
            });
        }

        let morph = compute_popover_morph(menu_r, anchor, 14.0, open_t, is_closing, false);
        r.draw_liquid_glass_ex(
            morph.rect,
            morph.radius,
            20.0,
            Theme::popover_surface(),
            Theme::glass_rim_light(),
            morph.glass_alpha,
            morph.shadow_scale,
            morph.blur_boost,
            self.glass_off(),
        );
        if morph.content_alpha <= 0.015 {
            return;
        }
        let morph_guard = self.begin_popover_morph_content(r, menu_r, &morph);

        let mut iy = menu_r.y + pad;
        for (icon, lbl, act) in primary_items {
            let ir = RectF::new(menu_r.x + pad, iy, menu_r.w - pad * 2.0, item_h);
            let hov = !is_closing && ir.contains(self.mouse_pos.0, self.mouse_pos.1);
            let hov_t = self.eval_hover_alpha(fnv1a_hover_key("loc_more_p", lbl), hov);
            if hov_t > 0.005 {
                let rh = Theme::row_hover();
                r.fill_rounded_rect(ir, 8.5, rh.with_alpha(rh.a * hov_t));
            }
            r.draw_icon(
                icon,
                RectF::new(ir.x + 10.0, ir.center_y() - 7.5, 15.0, 15.0),
                Theme::text_secondary().lerp(Theme::accent(), hov_t),
            );
            r.draw_text(
                lbl,
                RectF::new(ir.x + 33.0, ir.y, ir.w - 42.0, ir.h),
                13.0,
                500,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            if !is_closing {
                self.hit_regions.push(HitRegion {
                    rect: ir,
                    action: act,
                });
            }
            iy += item_h;
        }

        // Hairline separator between primary video items and secondary local utilities
        r.draw_line(
            menu_r.x + 12.0,
            iy + sep_h * 0.5,
            menu_r.right() - 12.0,
            iy + sep_h * 0.5,
            Theme::separator(),
            0.9,
        );
        iy += sep_h;

        for (icon, lbl, act) in secondary_items {
            let ir = RectF::new(menu_r.x + pad, iy, menu_r.w - pad * 2.0, item_h);
            let hov = !is_closing && ir.contains(self.mouse_pos.0, self.mouse_pos.1);
            let hov_t = self.eval_hover_alpha(fnv1a_hover_key("loc_more_s", lbl), hov);
            if hov_t > 0.005 {
                let rh = Theme::row_hover();
                r.fill_rounded_rect(ir, 8.5, rh.with_alpha(rh.a * hov_t));
            }
            r.draw_icon(
                icon,
                RectF::new(ir.x + 10.0, ir.center_y() - 7.5, 15.0, 15.0),
                Theme::text_secondary().lerp(Theme::accent(), hov_t),
            );
            r.draw_text(
                lbl,
                RectF::new(ir.x + 33.0, ir.y, ir.w - 42.0, ir.h),
                13.0,
                500,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            if !is_closing {
                self.hit_regions.push(HitRegion {
                    rect: ir,
                    action: act,
                });
            }
            iy += item_h;
        }

        Self::end_popover_morph_content(r, morph_guard);
    }

    /// Renders the `[加入歌单]` Liquid Glass dropdown popover during Batch Operations mode.
    pub(in crate::app_ui) fn draw_local_batch_playlist_popover(
        &mut self,
        r: &mut D2DRenderer,
        win_rect: RectF,
    ) {
        if !self.local_batch.active
            || !self.local_batch.playlist_menu_open
            || self.route != PageRoute::LocalMusic
        {
            self.local_batch.playlist_menu_rect = RectF::default();
            return;
        }
        self.hit_regions.push(HitRegion {
            rect: win_rect,
            action: UiAction::LocalBatchClosePlaylistMenu,
        });

        let mut rows: Vec<(Option<String>, String)> =
            vec![(None, "加入播放队列".to_string())];
        for (pid, name) in self.local_batch_available_playlists().into_iter().take(8) {
            rows.push((Some(pid), name));
        }

        let item_h = 34.0f32;
        let pad = 6.0f32;
        let menu_w = 236.0f32;
        let menu_h = pad * 2.0 + (rows.len() as f32) * item_h;
        let anchor = if self.local_batch.playlist_btn_rect.w > 0.0 {
            self.local_batch.playlist_btn_rect
        } else {
            RectF::new(win_rect.x + 360.0, 108.0, 96.0, 32.0)
        };
        let mx = anchor.x.clamp(
            win_rect.x + 12.0,
            (win_rect.right() - menu_w - 12.0).max(win_rect.x + 12.0),
        );
        let my = (anchor.bottom() + 6.0)
            .min((win_rect.bottom() - menu_h - 12.0).max(win_rect.y + 12.0));
        let menu_r = RectF::new(mx, my, menu_w, menu_h);
        self.local_batch.playlist_menu_rect = menu_r;

        self.hit_regions.push(HitRegion {
            rect: menu_r,
            action: UiAction::SwallowClick,
        });

        r.draw_liquid_glass_ex(
            menu_r,
            13.0,
            20.0,
            Theme::popover_surface(),
            Theme::glass_rim_light(),
            1.0,
            0.9,
            0.0,
            self.glass_off(),
        );

        for (i, (pid, label)) in rows.into_iter().enumerate() {
            let ir = RectF::new(
                menu_r.x + pad,
                menu_r.y + pad + (i as f32) * item_h,
                menu_r.w - pad * 2.0,
                item_h,
            );
            let hov = ir.contains(self.mouse_pos.0, self.mouse_pos.1);
            if hov {
                r.fill_rounded_rect(ir, 8.0, Theme::row_hover());
            }
            let icon = if pid.is_none() {
                SfIcon::QueueList
            } else {
                SfIcon::PlaylistGrid
            };
            r.draw_icon(
                icon,
                RectF::new(ir.x + 10.0, ir.center_y() - 7.0, 14.0, 14.0),
                if hov {
                    Theme::accent()
                } else {
                    Theme::text_secondary()
                },
            );
            r.draw_text(
                &label,
                RectF::new(ir.x + 32.0, ir.y, ir.w - 40.0, ir.h),
                12.8,
                500,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: ir,
                action: UiAction::LocalBatchAddToPlaylist {
                    playlist_id: pid,
                    playlist_name: label,
                },
            });
        }
    }

    pub(in crate::app_ui) fn draw_local_nas_empty_prompt(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        let card_w = w.min(680.0);
        let pad = 28.0f32;
        let acc = PlaybackBackend::Local.accent_color();
        let allow_hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H;

        let actions: [(&str, f32, bool, UiAction); 4] = [
            ("添加本地文件夹", 132.0, true, UiAction::PickLocalFolder),
            ("添加歌词库目录", 126.0, false, UiAction::PickLyricsLibraryDir),
            ("打开音频文件", 110.0, false, UiAction::PickLocalAudioFiles),
            ("配置 NAS 源", 104.0, false, UiAction::OpenSettingsForLocalNas),
        ];
        let mut bx = x0 + pad;
        let mut by = y + 12.0 + pad + 82.0;
        let max_bx = x0 + card_w - pad;
        let mut placed: Vec<(RectF, &str, bool, UiAction)> = Vec::with_capacity(4);
        for (lbl, bw, primary, act) in actions {
            if bx > x0 + pad && bx + bw > max_bx {
                bx = x0 + pad;
                by += 42.0;
            }
            placed.push((RectF::new(bx, by, bw, 34.0), lbl, primary, act));
            bx += bw + 10.0;
        }
        let card_h = (by + 34.0 + pad - (y + 12.0)).max(176.0);
        let card = RectF::new(x0, y + 12.0, card_w, card_h);

        r.fill_rounded_rect(card, 18.0, Theme::bg_elevated());
        r.stroke_rounded_rect(card, 18.0, acc.with_alpha(0.28), 1.0);

        let badge = RectF::new(card.x + pad, card.y + pad, 56.0, 56.0);
        r.fill_rounded_rect(badge, 14.0, acc.with_alpha(0.16));
        r.stroke_rounded_rect(badge, 14.0, acc.with_alpha(0.32), 1.0);
        r.draw_icon(SfIcon::Folder, badge.inset(14.0, 14.0), acc);

        let text_x = badge.right() + 18.0;
        let text_w = (card.right() - pad - text_x).max(140.0);
        r.draw_text(
            "构建你的本地与 NAS 音乐库",
            RectF::new(text_x, card.y + pad, text_w, 26.0),
            18.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        r.draw_text(
            "FLAC / ALAC / WAV / MP3 / AAC / OPUS · 支持 SMB / WebDAV / Subsonic 与拖放导入",
            RectF::new(text_x, card.y + pad + 30.0, text_w, 40.0),
            13.2,
            400,
            Theme::text_secondary(),
            TextAlign::Left,
            false,
            true,
        );

        let glass_off = self.glass_off();
        for (br, lbl, primary, act) in placed {
            let hov = allow_hov && br.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                br,
                br.h * 0.5,
                if primary {
                    GlassBtnVariant::Tinted(Theme::accent())
                } else {
                    GlassBtnVariant::Regular
                },
                hov,
                self.mouse_down && hov,
                self.mouse_pos,
                glass_off,
            );
            r.draw_text(
                lbl,
                br,
                12.8,
                if primary { 700 } else { 500 },
                if primary {
                    Color::rgb(255, 255, 255)
                } else {
                    Theme::text_primary()
                },
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: br,
                action: act,
            });
        }
        card.bottom() + 24.0
    }

    pub(in crate::app_ui) fn draw_spotify_empty_prompt(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        let card = RectF::new(x0, y + 12.0, w.min(640.0), 150.0);
        let acc = PlaybackBackend::Spotify.accent_color();
        r.fill_rounded_rect(card, 16.0, Theme::bg_elevated());
        r.stroke_rounded_rect(card, 16.0, acc.with_alpha(0.35), 1.0);
        r.draw_text(
            "连接 Spotify 账号",
            RectF::new(card.x + 22.0, card.y + 18.0, card.w - 44.0, 26.0),
            17.5,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        r.draw_text(
            "点击下方按钮打开内置 Edge Spotify 网页窗口并登录，或粘贴授权令牌 / sp_dc Cookie，即可同步你的歌单、收藏歌曲、听歌记录与完整曲库播放。",
            RectF::new(card.x + 22.0, card.y + 50.0, card.w - 44.0, 40.0),
            12.8,
            400,
            Theme::text_secondary(),
            TextAlign::Left,
            false,
            true,
        );
        let mut bx = card.x + 22.0;
        let by = card.bottom() - 46.0;
        for (lbl, bw, tint, act) in [
            ("打开 Spotify 登录窗口", 162.0f32, Some(acc), UiAction::StartSpotifyLogin),
            ("粘贴令牌 / sp_dc", 122.0, None, UiAction::PasteSpotifyToken),
            (
                "查看登录引导",
                104.0,
                None,
                UiAction::OpenSettingsSubpage(settings_nav::SettingsSectionId::Sources),
            ),
        ] {
            let br = RectF::new(bx, by, bw, 32.0);
            self.draw_ipad_pill_btn(r, br, lbl, tint, false, Some(act));
            bx += bw + 10.0;
        }
        card.bottom() + 24.0
    }

    pub(in crate::app_ui) fn draw_connect_account_prompt(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        let card = RectF::new(x0, y + 12.0, w.min(600.0), 162.0);
        let acc = self.settings.playback_backend.accent_color();
        r.fill_rounded_rect(card, 16.0, Theme::bg_elevated());
        r.stroke_rounded_rect(card, 16.0, Theme::separator(), 1.0);
        r.draw_text(
            "连接个人资料库",
            RectF::new(card.x + 22.0, card.y + 18.0, card.w - 44.0, 24.0),
            16.5,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        let step1_ok = self.official_account.signed_in || self.agent_status.connected;
        let step_line = if step1_ok {
            "步骤 1 已就绪（原装客户端已连接） · 步骤 2：点击下方粘贴授权令牌以同步云端歌单与收藏"
        } else {
            "步骤 1：先在原装客户端登录并播放 1 秒 · 步骤 2：粘贴授权令牌以同步云端歌单与收藏"
        };
        r.draw_text(
            step_line,
            RectF::new(card.x + 22.0, card.y + 46.0, card.w - 44.0, 22.0),
            12.2,
            500,
            if step1_ok {
                Theme::signal_green()
            } else {
                Theme::signal_amber()
            },
            TextAlign::Left,
            true,
            false,
        );
        r.draw_text(
            "如需查看完整三步配置引导或故障排查，可点击右侧按钮直接进入「音源与账号登录」。",
            RectF::new(card.x + 22.0, card.y + 72.0, card.w - 44.0, 34.0),
            12.2,
            400,
            Theme::text_secondary(),
            TextAlign::Left,
            false,
            true,
        );
        let paste_btn = RectF::new(card.x + 22.0, card.bottom() - 44.0, 146.0, 32.0);
        let phov = paste_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            paste_btn,
            16.0,
            GlassBtnVariant::Tinted(acc),
            phov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_text(
            "直接粘贴 Token",
            paste_btn,
            13.0,
            600,
            Theme::on_accent(acc),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: paste_btn,
            action: UiAction::PasteUserToken,
        });

        let btn = RectF::new(paste_btn.right() + 10.0, card.bottom() - 44.0, 128.0, 32.0);
        let bhov = btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            btn,
            16.0,
            GlassBtnVariant::Regular,
            bhov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_text(
            "查看配置引导",
            btn,
            13.0,
            500,
            Theme::text_primary(),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: btn,
            action: UiAction::OpenSettingsSubpage(settings_nav::SettingsSectionId::Sources),
        });
        card.bottom() + 24.0
    }

    pub(in crate::app_ui) fn draw_backend_login_empty_prompt(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        let be = self.settings.playback_backend;
        let acc = be.accent_color();
        let (title, body, primary_lbl, primary_act) = match be {
            PlaybackBackend::NetEase => (
                "登录网易云音乐账号",
                "支持手机扫码或粘贴 Cookie，登录后自动同步自建与收藏歌单、红心歌曲与每日推荐。",
                "扫码登录",
                UiAction::OpenSettingsSubpage(settings_nav::SettingsSectionId::Sources),
            ),
            PlaybackBackend::QQMusic => (
                "登录 QQ 音乐账号",
                "支持 QQ / 微信扫码登录或粘贴完整 Cookie，登录后自动同步「我喜欢」与个人歌单。",
                "前往扫码登录",
                UiAction::OpenSettingsSubpage(settings_nav::SettingsSectionId::Sources),
            ),
            PlaybackBackend::KuGou => (
                "登录酷狗音乐账号",
                "支持手机酷狗扫码登录或粘贴 Cookie，登录后自动同步个人歌单、关注歌手与每日推荐。",
                "前往扫码登录",
                UiAction::OpenSettingsSubpage(settings_nav::SettingsSectionId::Sources),
            ),
            PlaybackBackend::Bilibili => (
                "登录 B 站账号以同步收藏夹",
                "游客模式可继续浏览与搜索；登录 B 站账号后可同步个人收藏夹并解锁更高音质。",
                "前往扫码登录",
                UiAction::OpenSettingsSubpage(settings_nav::SettingsSectionId::Sources),
            ),
            _ => return y + 24.0,
        };
        let card = RectF::new(x0, y + 12.0, w.min(600.0), 148.0);
        r.fill_rounded_rect(card, 16.0, Theme::bg_elevated());
        r.stroke_rounded_rect(card, 16.0, acc.with_alpha(0.32), 1.0);
        r.draw_text(
            title,
            RectF::new(card.x + 22.0, card.y + 18.0, card.w - 44.0, 26.0),
            17.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        r.draw_text(
            body,
            RectF::new(card.x + 22.0, card.y + 48.0, card.w - 44.0, 40.0),
            12.6,
            400,
            Theme::text_secondary(),
            TextAlign::Left,
            false,
            true,
        );
        let by = card.bottom() - 44.0;
        let p_r = RectF::new(card.x + 22.0, by, 132.0, 32.0);
        self.draw_ipad_pill_btn(r, p_r, primary_lbl, Some(acc), false, Some(primary_act));
        let g_r = RectF::new(p_r.right() + 10.0, by, 116.0, 32.0);
        self.draw_ipad_pill_btn(
            r,
            g_r,
            "查看登录引导",
            None,
            false,
            Some(UiAction::OpenSettingsSubpage(
                settings_nav::SettingsSectionId::Sources,
            )),
        );
        card.bottom() + 24.0
    }

    pub(in crate::app_ui) fn draw_search_page(&mut self, r: &mut D2DRenderer, x0: f32, mut y: f32, w: f32) -> f32 {
        let trimmed = self.search_query.trim().to_string();
        let hdr = if trimmed.is_empty() {
            self.settings.playback_backend.search_placeholder().to_string()
        } else {
            format!("“{}” 的搜索结果", trimmed)
        };
        r.draw_text(
            &hdr,
            RectF::new(x0, y, (w - 150.0).max(200.0), 36.0),
            26.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        if self.search_loading && !trimmed.is_empty() {
            let sp_cx = x0 + w - 102.0;
            let sp_cy = y + 18.0;
            r.draw_loading_spinner(
                sp_cx,
                sp_cy,
                7.5,
                self.spinner_phase,
                Theme::accent(),
            );
            r.draw_text(
                "搜索中...",
                RectF::new(sp_cx + 14.0, y + 6.0, 86.0, 24.0),
                12.8,
                500,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
        }
        y += 44.0;

        // Ultra-fast flat iPadOS capsule filter tabs (zero heavy Liquid Glass refraction passes!)
        let filter_specs: [(&str, Option<usize>); 5] = [
            ("热门结果", None),
            ("歌曲", (!self.search_songs.is_empty()).then_some(self.search_songs.len())),
            ("艺人", (!self.search_artists.is_empty()).then_some(self.search_artists.len())),
            ("专辑", (!self.search_albums.is_empty()).then_some(self.search_albums.len())),
            (
                if self.settings.playback_backend == PlaybackBackend::Bilibili {
                    "收藏夹"
                } else {
                    "播放列表"
                },
                (!self.search_playlists.is_empty()).then_some(self.search_playlists.len()),
            ),
        ];
        let mut fx = x0;
        for (i, (label, cnt_opt)) in filter_specs.iter().enumerate() {
            let sel = self.search_filter == (i as u8);
            let txt = match cnt_opt {
                Some(n) => format!("{label} {n}"),
                None => (*label).to_string(),
            };
            let pill_w = (txt.chars().count() as f32 * 10.5 + 32.0).clamp(78.0, 128.0);
            let pill = RectF::new(fx, y, pill_w, 30.0);
            let hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H
                && pill.contains(self.mouse_pos.0, self.mouse_pos.1);
            let hov_t = self.eval_hover_alpha(fnv1a_hover_key("srch_pill", label), hov);
            let bg = if sel {
                Theme::accent()
            } else {
                Theme::ink(0.065 + 0.055 * hov_t)
            };
            r.fill_rounded_rect(pill, 15.0, bg);
            if !sel {
                r.stroke_rounded_rect(
                    pill,
                    15.0,
                    Theme::ink(0.08 + 0.08 * hov_t),
                    0.9,
                );
            }
            r.draw_text(
                &txt,
                pill,
                12.8,
                if sel { 600 } else { 500 },
                if sel { Color::rgb(255, 255, 255) } else { Theme::text_primary() },
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: pill,
                action: UiAction::SetSearchFilter(i as u8),
            });
            fx += pill_w + 8.0;
        }
        y += 44.0;

        if trimmed.is_empty() {
            let empty_hint = match self.settings.playback_backend {
                PlaybackBackend::Bilibili => {
                    "输入关键词搜索 B 站音频，或直接粘贴 BV 号 / b23.tv / 收藏夹 / UP 主链接（Ctrl+F 聚焦，回车自动打开分 P 列表）。"
                }
                PlaybackBackend::Local => {
                    "在左侧搜索栏输入本地与 NAS 曲库中的歌曲、专辑、艺人或目录名称（Ctrl+F 快捷聚焦）。"
                }
                PlaybackBackend::Spotify => {
                    "输入关键词搜索 Spotify 歌曲、专辑、艺人，或直接粘贴 open.spotify.com / spotify: 链接（回车直达详情页）。"
                }
                _ => {
                    "在左侧搜索栏输入歌曲、艺人、专辑或歌单名称（Ctrl+F 快捷聚焦，支持中文输入法与 Ctrl+V 粘贴）。"
                }
            };
            r.draw_text(
                empty_hint,
                RectF::new(x0, y + 8.0, w, 26.0),
                14.0,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
            y += 46.0;

            if !self.search_recent_queries.is_empty() {
                r.draw_text(
                    "最近搜索",
                    RectF::new(x0, y, 160.0, 24.0),
                    16.0,
                    700,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let clr_r = RectF::new(x0 + w - 64.0, y, 64.0, 24.0);
                let clr_hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H
                    && clr_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                r.draw_text(
                    "清除",
                    clr_r,
                    13.0,
                    500,
                    if clr_hov { Theme::text_primary() } else { Theme::accent() },
                    TextAlign::Right,
                    true,
                    false,
                );
                self.hit_regions.push(HitRegion {
                    rect: clr_r,
                    action: UiAction::ClearRecentSearches,
                });
                y += 32.0;

                let recent = self.search_recent_queries.clone();
                let mut rx = x0;
                let mut ry = y;
                for q in recent {
                    let chip_w = (q.chars().count() as f32 * 11.5 + 28.0).clamp(64.0, 240.0);
                    if rx + chip_w > x0 + w && rx > x0 {
                        rx = x0;
                        ry += 36.0;
                    }
                    let chip = RectF::new(rx, ry, chip_w, 29.0);
                    let hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H
                        && chip.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let hov_t = self.eval_hover_alpha(fnv1a_hover_key("srch_rec", &q), hov);
                    r.fill_rounded_rect(
                        chip,
                        14.5,
                        Theme::ink(0.07 + 0.06 * hov_t),
                    );
                    r.stroke_rounded_rect(chip, 14.5, Theme::ink(0.10), 0.9);
                    r.draw_text(
                        &q,
                        chip.inset(10.0, 0.0),
                        12.8,
                        500,
                        Theme::text_primary(),
                        TextAlign::Center,
                        true,
                        false,
                    );
                    self.hit_regions.push(HitRegion {
                        rect: chip,
                        action: UiAction::RunSearchQuery(q),
                    });
                    rx += chip_w + 8.0;
                }
                y = ry + 48.0;
            }
            return y + 20.0;
        }

        // Instant 0ms Local Library Matches (shown immediately while online search loads or alongside Overview!)
        if self.search_filter == 0
            && (!self.search_local_cards.is_empty() || !self.search_local_songs.is_empty())
        {
            r.draw_text(
                "来自你的资料库",
                RectF::new(x0, y, w, 26.0),
                17.5,
                700,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            y += 32.0;
            if !self.search_local_songs.is_empty() {
                let ls = std::mem::take(&mut self.search_local_songs);
                y = self.draw_tracklist_rows(r, x0, y, w, &ls, TrackListSource::SearchLocalSongs);
                self.search_local_songs = ls;
                y += 12.0;
            }
            if !self.search_local_cards.is_empty() {
                let lc = std::mem::take(&mut self.search_local_cards);
                y = self.draw_media_card_grid(r, x0, y, w, &lc);
                self.search_local_cards = lc;
                y += 18.0;
            }
        }

        let has_remote = !self.search_songs.is_empty()
            || !self.search_artists.is_empty()
            || !self.search_albums.is_empty()
            || !self.search_playlists.is_empty();

        if self.search_loading && !has_remote {
            y = self.draw_skeleton_track_rows(r, x0, y, w, 5);
            y += 10.0;
            y = self.draw_skeleton_card_grid(r, x0, y, w, 1);
            return y + 24.0;
        }

        if let Some(err) = self.search_error.clone() {
            if !has_remote {
                let card = RectF::new(x0, y + 6.0, w.min(560.0), 86.0);
                r.fill_rounded_rect(card, 12.0, Theme::ink(0.05));
                r.stroke_rounded_rect(card, 12.0, Theme::ink(0.09), 1.0);
                r.draw_text(
                    &format!("搜索请求失败：{err}"),
                    RectF::new(card.x + 16.0, card.y + 14.0, card.w - 32.0, 22.0),
                    13.5,
                    500,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let retry_btn = RectF::new(card.x + 16.0, card.y + 44.0, 84.0, 28.0);
                r.fill_rounded_rect(retry_btn, 14.0, Theme::accent());
                r.draw_text(
                    "重试",
                    retry_btn,
                    12.8,
                    600,
                    Color::rgb(255, 255, 255),
                    TextAlign::Center,
                    true,
                    false,
                );
                self.hit_regions.push(HitRegion {
                    rect: retry_btn,
                    action: UiAction::RefreshCurrentView,
                });
                return card.bottom() + 28.0;
            }
        }

        if !self.search_loading
            && !has_remote
            && self.search_local_cards.is_empty()
            && self.search_local_songs.is_empty()
            && self.last_search_typed.is_none()
        {
            r.draw_text(
                &format!("未找到与 “{trimmed}” 相关的结果，请尝试更换关键词。"),
                RectF::new(x0, y + 14.0, w, 28.0),
                14.2,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
            return y + 72.0;
        }

        // Section helper for Overview "查看全部 ›" links
        let draw_section_hdr = |r: &mut D2DRenderer,
                                    hit_regions: &mut Vec<HitRegion>,
                                    title: &str,
                                    total_n: usize,
                                    overview_cap: usize,
                                    target_filter: u8,
                                    cur_filter: u8,
                                    sy: f32| {
            r.draw_text(
                title,
                RectF::new(x0, sy, (w - 110.0).max(160.0), 26.0),
                18.0,
                700,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            if cur_filter == 0 && total_n > overview_cap {
                let more_r = RectF::new(x0 + w - 96.0, sy + 2.0, 96.0, 24.0);
                r.draw_text(
                    &format!("查看全部 ({total_n}) ›"),
                    more_r,
                    12.6,
                    500,
                    Theme::accent(),
                    TextAlign::Right,
                    true,
                    false,
                );
                hit_regions.push(HitRegion {
                    rect: more_r,
                    action: UiAction::SetSearchFilter(target_filter),
                });
            }
        };

        let is_bili = self.settings.playback_backend == PlaybackBackend::Bilibili;
        let songs_overview_cap = if is_bili { 16 } else { 5 };
        let cards_overview_cap = if is_bili { 12 } else { 6 };

        if (self.search_filter == 0 || self.search_filter == 1) && !self.search_songs.is_empty() {
            let total_s = self.search_songs.len();
            let cur_f = self.search_filter;
            draw_section_hdr(
                r,
                &mut self.hit_regions,
                "歌曲",
                total_s,
                songs_overview_cap,
                1,
                cur_f,
                y,
            );
            y += 32.0;
            let s = std::mem::take(&mut self.search_songs);
            let lim = if self.search_filter == 0 {
                s.len().min(songs_overview_cap)
            } else {
                s.len()
            };
            y = self.draw_tracklist_rows(r, x0, y, w, &s[..lim], TrackListSource::SearchSongs);
            self.search_songs = s;
            y += 22.0;
        }

        if (self.search_filter == 0 || self.search_filter == 2) && !self.search_artists.is_empty() {
            let total_ar = self.search_artists.len();
            let cur_f = self.search_filter;
            draw_section_hdr(r, &mut self.hit_regions, "艺人", total_ar, 6, 2, cur_f, y);
            y += 32.0;
            let ar = std::mem::take(&mut self.search_artists);
            let lim = if self.search_filter == 0 {
                ar.len().min(6)
            } else {
                ar.len()
            };
            y = self.draw_media_card_grid(r, x0, y, w, &ar[..lim]);
            self.search_artists = ar;
            y += 22.0;
        }

        if (self.search_filter == 0 || self.search_filter == 3) && !self.search_albums.is_empty() {
            let total_al = self.search_albums.len();
            let cur_f = self.search_filter;
            draw_section_hdr(
                r,
                &mut self.hit_regions,
                if is_bili { "视频与分 P" } else { "专辑" },
                total_al,
                cards_overview_cap,
                3,
                cur_f,
                y,
            );
            y += 32.0;
            let a = std::mem::take(&mut self.search_albums);
            let lim = if self.search_filter == 0 {
                a.len().min(cards_overview_cap)
            } else {
                a.len()
            };
            y = self.draw_media_card_grid(r, x0, y, w, &a[..lim]);
            self.search_albums = a;
            y += 22.0;
        }

        if (self.search_filter == 0 || self.search_filter == 4) && !self.search_playlists.is_empty()
        {
            let total_pl = self.search_playlists.len();
            let cur_f = self.search_filter;
            draw_section_hdr(
                r,
                &mut self.hit_regions,
                if is_bili { "收藏夹与合集" } else { "播放列表" },
                total_pl,
                6,
                4,
                cur_f,
                y,
            );
            y += 32.0;
            let p = std::mem::take(&mut self.search_playlists);
            let lim = if self.search_filter == 0 {
                p.len().min(6)
            } else {
                p.len()
            };
            y = self.draw_media_card_grid(r, x0, y, w, &p[..lim]);
            self.search_playlists = p;
            y += 18.0;
        }

        // Bilibili multi-page search pagination bar (`上一页` / `第 N / M 页 (共 X 条)` / `下一页`)
        if is_bili && (has_remote || self.search_num_pages > 1) {
            y = self.draw_bili_search_pagination_bar(r, x0, y + 6.0, w);
        }

        y
    }

    pub(in crate::app_ui) fn draw_bili_search_pagination_bar(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        let cur_page = self.search_page.max(1);
        let num_pages = self.search_num_pages.max(cur_page);
        let total_res = self.search_total_results.max(self.search_songs.len() as u32);
        let can_prev = !self.search_loading && cur_page > 1;
        let can_next = !self.search_loading && (cur_page < num_pages || self.search_has_more);

        let bar_h = 44.0f32;
        let bar = RectF::new(x0, y, w, bar_h);
        let center_x = bar.center_x();
        let pill_h = 34.0f32;
        let pill_y = y + (bar_h - pill_h) * 0.5;
        let info_txt = format!("第 {cur_page} / {num_pages} 页 (共 {total_res} 条)");
        let info_w = (r.measure_single_line_text_width(&info_txt, 13.0, 600) + 34.0).clamp(150.0, 260.0);
        let btn_w = 88.0f32;
        let gap = 12.0f32;

        let info_r = RectF::new(center_x - info_w * 0.5, pill_y, info_w, pill_h);
        let prev_r = RectF::new(info_r.x - gap - btn_w, pill_y, btn_w, pill_h);
        let next_r = RectF::new(info_r.right() + gap, pill_y, btn_w, pill_h);

        // Center page status pill
        r.fill_rounded_rect(info_r, pill_h * 0.5, Theme::ink(0.065));
        r.stroke_rounded_rect(info_r, pill_h * 0.5, Theme::ink(0.11), 0.9);
        r.draw_text(
            &info_txt,
            info_r,
            13.0,
            600,
            Theme::text_primary(),
            TextAlign::Center,
            true,
            false,
        );

        let (mx, my) = self.mouse_pos;
        for (key, rect, label, enabled, action) in [
            ("bili_pg_prev", prev_r, "上一页", can_prev, UiAction::SearchPrevPage),
            ("bili_pg_next", next_r, "下一页", can_next, UiAction::SearchNextPage),
        ] {
            let hov = enabled && my >= TOP_BAR_GUARD_H && rect.contains(mx, my);
            let hov_t = self.eval_hover_alpha(fnv1a_hover_key("srch_pg", key), hov);
            let bg = if !enabled {
                Theme::ink(0.035)
            } else if hov && self.mouse_down {
                Theme::accent().with_alpha(0.88)
            } else if hov {
                Theme::accent().with_alpha(0.18 + 0.14 * hov_t)
            } else {
                Theme::ink(0.08)
            };
            let border = if enabled && hov {
                Theme::accent().with_alpha(0.60)
            } else {
                Theme::ink(if enabled { 0.14 } else { 0.06 })
            };
            let fg = if !enabled {
                Theme::text_muted()
            } else if hov && self.mouse_down {
                Color::rgb(255, 255, 255)
            } else {
                Theme::text_primary()
            };
            r.fill_rounded_rect(rect, pill_h * 0.5, bg);
            r.stroke_rounded_rect(rect, pill_h * 0.5, border, 0.9);
            r.draw_text(label, rect, 13.0, if enabled { 600 } else { 450 }, fg, TextAlign::Center, true, false);
            if enabled {
                self.hit_regions.push(HitRegion { rect, action });
            }
        }

        y + bar_h + 18.0
    }

    pub(in crate::app_ui) fn draw_downloads_page(&mut self, r: &mut D2DRenderer, x0: f32, mut y: f32, w: f32) -> f32 {
        let pending_cnt = self.pending_am_sync_count();
        r.draw_text(
            "已下载",
            RectF::new(x0, y, 160.0, 38.0),
            28.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );

        let open_btn = RectF::new(x0 + w - 114.0, y + 4.0, 114.0, 30.0);
        let open_hov = open_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            open_btn,
            15.0,
            GlassBtnVariant::Regular,
            open_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_text(
            "打开本地目录",
            open_btn,
            12.4,
            500,
            Theme::text_primary(),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: open_btn,
            action: UiAction::OpenDownloadsFolder,
        });

        let mut left_cursor = open_btn.x;

        if self.am_sync_running {
            let cancel_w = 84.0;
            let cancel_btn = RectF::new(left_cursor - cancel_w - 8.0, y + 4.0, cancel_w, 30.0);
            let cancel_hov = cancel_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                cancel_btn,
                15.0,
                GlassBtnVariant::Tinted(Theme::accent()),
                cancel_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                "取消同步",
                cancel_btn,
                12.1,
                600,
                Theme::text_primary(),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: cancel_btn,
                action: UiAction::CancelAmLibrarySync,
            });
            left_cursor = cancel_btn.x;
        }

        // Dedicated 「同步资料库」 button on the Downloads page (wakes Apple Music, auto-syncs & verifies!)
        let sync_w = if self.am_sync_running {
            132.0
        } else if pending_cnt > 0 {
            138.0
        } else {
            116.0
        };
        let sync_btn = RectF::new(left_cursor - sync_w - 8.0, y + 4.0, sync_w, 30.0);
        let sync_hov = sync_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            sync_btn,
            15.0,
            if self.am_sync_running {
                GlassBtnVariant::Tinted(Theme::signal_amber())
            } else if pending_cnt > 0 {
                GlassBtnVariant::Tinted(Theme::accent())
            } else {
                GlassBtnVariant::Regular
            },
            sync_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        let sync_fg = if self.am_sync_running || pending_cnt > 0 {
            Color::rgb(255, 255, 255)
        } else {
            Theme::text_primary()
        };
        if self.am_sync_running {
            r.draw_loading_spinner(
                sync_btn.x + 16.0,
                sync_btn.center_y(),
                5.8,
                self.spinner_phase,
                sync_fg,
            );
        } else {
            r.draw_icon(
                SfIcon::UploadCloud,
                RectF::new(sync_btn.x + 10.0, sync_btn.y + 7.5, 15.0, 15.0),
                sync_fg,
            );
        }
        let sync_lbl = if self.am_sync_running {
            "同步验证中...".to_string()
        } else if pending_cnt > 0 {
            format!("同步资料库 ({pending_cnt})")
        } else {
            "同步资料库".to_string()
        };
        r.draw_text(
            &sync_lbl,
            RectF::new(sync_btn.x + 26.0, sync_btn.y, sync_btn.w - 32.0, sync_btn.h),
            12.3,
            if pending_cnt > 0 || self.am_sync_running { 600 } else { 500 },
            sync_fg,
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: sync_btn,
            action: UiAction::SyncAmLibraryAndVerify { playlist_id: None },
        });

        left_cursor = sync_btn.x;
        if left_cursor - x0 >= 220.0 {
            let pause_btn = RectF::new(left_cursor - 108.0, y + 4.0, 100.0, 30.0);
            let pause_hov = pause_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                pause_btn,
                15.0,
                if self.downloads_paused {
                    GlassBtnVariant::Tinted(Theme::signal_amber())
                } else {
                    GlassBtnVariant::Regular
                },
                pause_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                if self.downloads_paused {
                    "恢复下载队列"
                } else {
                    "暂停下载队列"
                },
                pause_btn,
                12.2,
                500,
                if self.downloads_paused {
                    Color::rgb(255, 255, 255)
                } else {
                    Theme::text_primary()
                },
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: pause_btn,
                action: UiAction::TogglePauseDownloads(!self.downloads_paused),
            });
            left_cursor = pause_btn.x;
        }

        if left_cursor - x0 >= 282.0 {
            let up_btn = RectF::new(left_cursor - 160.0, y + 4.0, 152.0, 30.0);
            let up_hov = up_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                up_btn,
                15.0,
                if self.local_am_upload_running {
                    GlassBtnVariant::Tinted(Theme::signal_amber())
                } else {
                    GlassBtnVariant::Regular
                },
                up_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            let dl_up_fg = if self.local_am_upload_running {
                Color::rgb(255, 255, 255)
            } else {
                Theme::text_primary()
            };
            r.draw_icon(
                SfIcon::UploadCloud,
                RectF::new(up_btn.x + 10.0, up_btn.y + 7.5, 15.0, 15.0),
                dl_up_fg,
            );
            r.draw_text(
                if self.local_am_upload_running {
                    "上传转码中..."
                } else {
                    "上传本地音频 (实验性)"
                },
                RectF::new(up_btn.x + 26.0, up_btn.y, up_btn.w - 32.0, up_btn.h),
                11.8,
                500,
                dl_up_fg,
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: up_btn,
                action: UiAction::UploadLocalFilesToAmLibrary,
            });
        }

        y += 46.0;
        let mb = (self.downloads_info.total_bytes as f64) / (1024.0 * 1024.0);
        let summary = format!(
            "共 {} 项离线音频缓存 · 占用 {:.1} MB · 待同步 Apple Music：{} 首 · 路径：{}",
            self.downloads_info.items.len(),
            mb,
            pending_cnt,
            if self.downloads_info.media_folder.is_empty() {
                "默认媒体目录"
            } else {
                &self.downloads_info.media_folder
            }
        );
        r.draw_text(
            &summary,
            RectF::new(x0, y, w, 22.0),
            12.8,
            400,
            Theme::text_secondary(),
            TextAlign::Left,
            true,
            false,
        );
        y += 30.0;

        // Pending Apple Music Sync Ledger Card (displays ALL unreconciled tracks with frustum culling — no silent cap!)
        let pending_entries: Vec<am_import::AmPendingSyncEntry> = self
            .am_pending_sync
            .iter()
            .filter(|e| e.status != am_import::AmSyncVerifyStatus::VerifiedSynced)
            .cloned()
            .collect();
        if !pending_entries.is_empty()
            || pending_cnt > 0
            || self.am_sync_running
            || self.am_sync_last_report.is_some()
        {
            let status_line_h = if self.am_sync_status_text.is_some()
                || self.am_sync_last_report.is_some()
            {
                24.0
            } else {
                0.0
            };
            let row_stride = 52.0f32;
            let rows_h = (pending_entries.len() as f32) * row_stride;
            let extra_hint_h = if pending_entries.is_empty() && pending_cnt > 0 {
                34.0
            } else {
                0.0
            };
            let card_h = 46.0 + status_line_h + rows_h + extra_hint_h + 12.0;
            let card = RectF::new(x0, y, w, card_h);
            r.fill_rounded_rect(card, 14.0, Color::rgba(250, 45, 72, 0.08));
            r.stroke_rounded_rect(card, 14.0, Theme::accent().with_alpha(0.32), 1.0);

            let mut cy = card.y + 12.0;
            // Small red status dot + title
            if pending_cnt > 0 {
                r.fill_circle(card.x + 20.0, cy + 12.0, 4.0, Theme::accent());
            }
            let sec_title = if pending_cnt > 0 {
                format!("多源上传资料库 (实验性) · 待同步 {pending_cnt} 首")
            } else {
                "Apple Music 资料库同步状态 (实验性)".to_string()
            };
            r.draw_text(
                &sec_title,
                RectF::new(
                    card.x + if pending_cnt > 0 { 32.0 } else { 16.0 },
                    cy,
                    card.w - 170.0,
                    24.0,
                ),
                14.5,
                700,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            let dir_btn = RectF::new(card.right() - 122.0, cy, 108.0, 24.0);
            let dir_hov = dir_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                dir_btn,
                12.0,
                GlassBtnVariant::Regular,
                dir_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                "打开导入目录",
                dir_btn,
                11.4,
                500,
                Theme::text_secondary(),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: dir_btn,
                action: UiAction::OpenAmAutoAddFolder,
            });
            cy += 30.0;

            if let Some(ref prog) = self.am_sync_status_text {
                r.draw_text(
                    prog,
                    RectF::new(card.x + 16.0, cy, card.w - 32.0, 20.0),
                    12.2,
                    500,
                    Theme::signal_amber(),
                    TextAlign::Left,
                    true,
                    false,
                );
                cy += 24.0;
            } else if let Some((ref rep, ok)) = self.am_sync_last_report {
                r.draw_text(
                    rep,
                    RectF::new(card.x + 16.0, cy, card.w - 32.0, 20.0),
                    12.2,
                    500,
                    if ok { Theme::signal_green() } else { Theme::accent() },
                    TextAlign::Left,
                    true,
                    false,
                );
                cy += 24.0;
            }

            if pending_entries.is_empty() && pending_cnt > 0 {
                r.draw_text(
                    "检测到 Apple Music 自动导入目录中有待导入的音频文件，点击右上角「同步资料库」即可唤起 Apple Music 导入并验证。",
                    RectF::new(card.x + 16.0, cy + 4.0, card.w - 32.0, 24.0),
                    12.3,
                    400,
                    Theme::text_secondary(),
                    TextAlign::Left,
                    true,
                    false,
                );
            } else {
                let view_h = r.logical_height();
                let show_row_actions = !self.am_sync_running && w >= 460.0;
                for ent in &pending_entries {
                    if cy + 46.0 < -60.0 || cy > view_h + 80.0 {
                        cy += row_stride;
                        continue;
                    }
                    let prow = RectF::new(card.x + 12.0, cy, card.w - 24.0, 46.0);
                    let phov = prow.contains(self.mouse_pos.0, self.mouse_pos.1);
                    r.fill_rounded_rect(
                        prow,
                        9.0,
                        if phov { Theme::row_hover() } else { Theme::ink(0.04) },
                    );
                    let right_reserved = if show_row_actions { 206.0 } else { 126.0 };
                    let pl_note = if !ent.target_playlists.is_empty() {
                        let names: Vec<&str> = ent
                            .target_playlists
                            .iter()
                            .map(|(_, n)| n.as_str())
                            .take(2)
                            .collect();
                        format!(" · 歌单「{}」", names.join(" / "))
                    } else {
                        String::new()
                    };
                    r.draw_text(
                        &ent.title,
                        RectF::new(
                            prow.x + 12.0,
                            prow.y + 4.0,
                            (prow.w - right_reserved).max(80.0),
                            19.0,
                        ),
                        13.5,
                        600,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let err_note = match &ent.status {
                        am_import::AmSyncVerifyStatus::VerifyFailed(reason) if !reason.trim().is_empty() => {
                            Some(reason.as_str())
                        }
                        _ if !ent.last_error.trim().is_empty() => Some(ent.last_error.as_str()),
                        _ => None,
                    };
                    let (sub, sub_col) = if let Some(err_txt) = err_note {
                        (
                            format!(
                                "{} · {}",
                                if ent.artist.is_empty() { "未知艺人" } else { &ent.artist },
                                err_txt
                            ),
                            Color::rgba(255, 138, 152, 0.95),
                        )
                    } else {
                        (
                            format!(
                                "{} · {} · {}{pl_note}",
                                if ent.artist.is_empty() { "未知艺人" } else { &ent.artist },
                                ent.source_platform,
                                ent.output_format
                            ),
                            Theme::text_secondary(),
                        )
                    };
                    r.draw_text(
                        &sub,
                        RectF::new(
                            prow.x + 12.0,
                            prow.y + 24.0,
                            (prow.w - right_reserved).max(80.0),
                            16.0,
                        ),
                        11.5,
                        400,
                        sub_col,
                        TextAlign::Left,
                        true,
                        false,
                    );

                    // Row click plays the staged/hybrid track (pushed BEFORE action pills so pills win hit-testing)
                    self.hit_regions.push(HitRegion {
                        rect: prow,
                        action: UiAction::PlaySingleTrack(ent.to_hybrid_track()),
                    });

                    let mut action_right = prow.right() - 10.0;
                    if show_row_actions {
                        let del_r = RectF::new(action_right - 26.0, prow.y + 11.0, 26.0, 24.0);
                        let del_hov = del_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                        r.fill_rounded_rect(
                            del_r,
                            7.0,
                            if del_hov {
                                Color::rgba(250, 45, 72, 0.30)
                            } else {
                                Theme::ink(0.08)
                            },
                        );
                        r.draw_text(
                            "×",
                            del_r,
                            13.5,
                            600,
                            if del_hov { Theme::text_primary() } else { Theme::text_secondary() },
                            TextAlign::Center,
                            true,
                            false,
                        );
                        self.hit_regions.push(HitRegion {
                            rect: del_r,
                            action: UiAction::DeletePendingSyncEntry(ent.id.clone()),
                        });
                        action_right = del_r.x - 6.0;

                        let retry_r = RectF::new(action_right - 46.0, prow.y + 11.0, 46.0, 24.0);
                        let retry_hov = retry_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                        r.fill_rounded_rect(
                            retry_r,
                            7.0,
                            if retry_hov {
                                Theme::accent().with_alpha(0.32)
                            } else {
                                Theme::ink(0.08)
                            },
                        );
                        r.draw_text(
                            "重试",
                            retry_r,
                            11.2,
                            600,
                            Theme::text_primary(),
                            TextAlign::Center,
                            true,
                            false,
                        );
                        self.hit_regions.push(HitRegion {
                            rect: retry_r,
                            action: UiAction::RetrySyncSinglePendingTrack(ent.id.clone()),
                        });
                        action_right = retry_r.x - 6.0;
                    }

                    let badge = ent.status.short_badge();
                    let badge_r = RectF::new(action_right - 98.0, prow.y + 12.0, 98.0, 22.0);
                    let (bg_c, fg_c) = match &ent.status {
                        am_import::AmSyncVerifyStatus::Syncing => (
                            Color::rgba(255, 184, 0, 0.18),
                            Theme::signal_amber(),
                        ),
                        am_import::AmSyncVerifyStatus::LocalIngestedAwaitingCloud => (
                            Color::rgba(92, 184, 255, 0.18),
                            Color::rgba(148, 212, 255, 0.96),
                        ),
                        am_import::AmSyncVerifyStatus::VerifyFailed(_) => (
                            Color::rgba(250, 45, 72, 0.22),
                            Color::rgba(255, 130, 146, 0.98),
                        ),
                        _ => (
                            Color::rgba(250, 45, 72, 0.16),
                            Color::rgba(255, 136, 152, 0.96),
                        ),
                    };
                    r.fill_rounded_rect(badge_r, 8.0, bg_c);
                    r.draw_text(
                        badge,
                        badge_r,
                        11.0,
                        600,
                        fg_c,
                        TextAlign::Center,
                        true,
                        false,
                    );
                    cy += row_stride;
                }
            }
            y += card_h + 18.0;
        }

        let items = std::mem::take(&mut self.downloads_info.items);
        if items.is_empty() {
            r.draw_text(
                "本地目录暂无已缓存的离线音频文件。",
                RectF::new(x0, y + 20.0, w, 26.0),
                14.0,
                400,
                Theme::text_muted(),
                TextAlign::Left,
                true,
                false,
            );
            return y + 70.0;
        }

        let view_h = r.logical_height();
        for item in &items {
            if y + 54.0 < -60.0 || y > view_h + 80.0 {
                y += 62.0;
                continue;
            }
            let row = RectF::new(x0, y, w, 54.0);
            r.fill_rounded_rect(row, 10.0, Theme::bg_elevated());
            r.draw_text(
                &item.title,
                RectF::new(row.x + 16.0, row.y + 7.0, row.w - 230.0, 20.0),
                14.0,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            let meta = format!(
                "{} · {} · {:.1} MB",
                item.artist,
                item.format,
                (item.size_bytes as f64) / (1024.0 * 1024.0)
            );
            r.draw_text(
                &meta,
                RectF::new(row.x + 16.0, row.y + 28.0, row.w - 230.0, 18.0),
                12.0,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );

            let rev_btn = RectF::new(row.right() - 106.0, row.y + 13.0, 44.0, 28.0);
            let del_btn = RectF::new(row.right() - 54.0, row.y + 13.0, 40.0, 28.0);
            let rev_hov = rev_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            let del_hov = del_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                rev_btn,
                7.0,
                GlassBtnVariant::Regular,
                rev_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_icon(SfIcon::Folder, rev_btn.inset(6.0, 6.0), Theme::text_primary());
            r.draw_liquid_glass_button(
                del_btn,
                7.0,
                GlassBtnVariant::Tinted(Theme::accent()),
                del_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_icon(SfIcon::Trash, del_btn.inset(6.0, 6.0), Color::rgb(255, 255, 255));

            self.hit_regions.push(HitRegion {
                rect: rev_btn,
                action: UiAction::RevealDownload(item.path.clone()),
            });
            self.hit_regions.push(HitRegion {
                rect: del_btn,
                action: UiAction::DeleteDownload(item.path.clone()),
            });
            y += 62.0;
        }
        self.downloads_info.items = items;
        y
    }
}

#[cfg(test)]
mod local_missing_art_cache_tests {
    use super::*;

    fn mk_local_track(id: &str, art: Option<&str>) -> AgentTrackInput {
        AgentTrackInput {
            id: id.to_string(),
            name: format!("Track {id}"),
            artist_name: "Artist".to_string(),
            album_name: "Album".to_string(),
            artwork_url: art.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn local_has_missing_artwork_caches_and_invalidates_on_rev_bump() {
        let mut ui = AppUi::new(0);
        assert!(!ui.local_has_missing_artwork());

        ui.local_songs = vec![
            mk_local_track("local:1", Some("local-art://1")),
            mk_local_track("local:2", None),
        ];
        ui.local_lib_rev = ui.local_lib_rev.wrapping_add(1);
        assert!(ui.local_has_missing_artwork());
        // Repeat call hits O(1) cache cleanly.
        assert!(ui.local_has_missing_artwork());

        // Patching artwork + bumping `local_lib_rev` invalidates cache.
        ui.local_songs[1].artwork_url = Some("local-art://2".to_string());
        ui.local_lib_rev = ui.local_lib_rev.wrapping_add(1);
        assert!(!ui.local_has_missing_artwork());
    }
}
