use super::*;

// ============================================================================
// Song Parsing & `musicu.fcg` Transport
// ============================================================================

pub fn parse_qq_song_modern(v: &Value, fallback_art: Option<&str>) -> Option<AgentTrackInput> {
    let mid = v
        .get("mid")
        .or_else(|| v.get("songmid"))
        .or_else(|| v.get("song_mid"))
        .and_then(Value::as_str)?
        .trim()
        .to_string();
    if mid.is_empty() {
        return None;
    }
    let raw_name = v
        .get("name")
        .or_else(|| v.get("title"))
        .or_else(|| v.get("songname"))
        .and_then(Value::as_str)?
        .trim();
    let name = strip_html_em_tags(raw_name);
    if name.is_empty() {
        return None;
    }

    let artist_name = v
        .get("singer")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    s.get("name")
                        .or_else(|| s.get("title"))
                        .and_then(Value::as_str)
                        .map(strip_html_em_tags)
                        .filter(|nm| !nm.is_empty())
                })
                .collect::<Vec<_>>()
                .join(" / ")
        })
        .unwrap_or_default();

    let album_name = v
        .pointer("/album/name")
        .or_else(|| v.pointer("/album/title"))
        .or_else(|| v.get("albumname"))
        .and_then(Value::as_str)
        .map(strip_html_em_tags)
        .unwrap_or_default();

    let artwork_url = v
        .pointer("/album/mid")
        .and_then(Value::as_str)
        .and_then(qq_album_cover)
        .or_else(|| {
            v.pointer("/album/pmid")
                .and_then(Value::as_str)
                .and_then(qq_album_cover)
        })
        .or_else(|| {
            v.get("albummid")
                .and_then(Value::as_str)
                .and_then(qq_album_cover)
        })
        .or_else(|| {
            v.get("albumpmid")
                .and_then(Value::as_str)
                .and_then(qq_album_cover)
        })
        .or_else(|| non_placeholder_qq_fallback(fallback_art));

    let media_mid = v
        .pointer("/file/media_mid")
        .or_else(|| v.get("strMediaMid"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&mid)
        .to_string();

    let duration_sec = v
        .get("interval")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);

    let mut audio_traits = Vec::new();
    let has_master_new = v
        .pointer("/file/size_new")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().take(2).any(|x| json_u64(x).unwrap_or(0) > 0));
    if v.pointer("/file/size_hires").and_then(json_u64).unwrap_or(0) > 0 || has_master_new {
        audio_traits.push("hi-res-lossless".to_string());
    } else if v.pointer("/file/size_flac").and_then(json_u64).unwrap_or(0) > 0
        || v.get("sizeflac").and_then(json_u64).unwrap_or(0) > 0
    {
        audio_traits.push("lossless".to_string());
    }
    if v.pointer("/pay/pay_play").and_then(Value::as_i64).unwrap_or(0) == 1
        || v.pointer("/pay/payplay").and_then(Value::as_i64).unwrap_or(0) == 1
    {
        audio_traits.push("vip".to_string());
    }

    Some(AgentTrackInput {
        id: format!("qq:{mid}"),
        catalog_id: Some(media_mid),
        kind: Some("qq-song".to_string()),
        name,
        artist_name,
        album_name,
        duration_sec,
        artwork_url,
        audio_traits,
    })
}

/// Constructs a unified Web `y.qq.com` `comm` payload shared by `verify_account_profile`,
/// `request_vkey_batch`, and Stage 4 of `resolve_song_stream` (no Android Lite `qqmusiclight` fields).
pub(super) fn build_qq_web_comm(auth: &QQCookieAuth, ct: u32, guid: &str) -> Value {
    let uin_str = if auth.uin.is_empty() {
        "0"
    } else {
        auth.uin.as_str()
    };
    let mut comm = json!({
        "ct": ct,
        "cv": 0,
        "format": "json",
        "platform": "yqq",
        "tmeAppID": "qqmusic",
        "guid": guid,
        "g_tk": auth.g_tk,
        "g_tk_new_20200303": auth.g_tk,
        "uin": uin_str,
        "qq": uin_str
    });
    if !auth.keyst.is_empty() {
        comm["authst"] = Value::String(auth.keyst.clone());
    }
    if auth.login_type > 0 {
        comm["tmeLoginType"] = json!(auth.login_type);
    }
    comm
}

pub(super) async fn qq_musicu_with_exact_comm(
    mut body: Value,
    cookie: Option<&str>,
    comm: Value,
) -> Result<Value, String> {
    let auth = cookie.map(parse_qq_cookie_auth).unwrap_or_default();
    if let Some(obj) = body.as_object_mut() {
        obj.insert("comm".to_string(), comm);
    }
    let mut req = QQ_HTTP
        .post(QQ_MUSICU_URL)
        .header("Referer", QQ_REFERER)
        .header("Origin", QQ_ORIGIN)
        .header("Content-Type", "application/json")
        .json(&body);
    if !auth.normalized_cookie.is_empty()
        && !auth.normalized_cookie.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        req = req.header("Cookie", auth.normalized_cookie.as_str());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("QQ 音乐接口请求失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("QQ 音乐接口 HTTP {}", resp.status().as_u16()));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| format!("QQ 音乐响应解析失败: {e}"))
}

pub(super) fn build_qq_musicu_write_url(auth: &QQCookieAuth, g_tk: u64, g_tk_new: u64) -> String {
    let login_uin = if !auth.uin.is_empty() && auth.uin.bytes().all(|b| b.is_ascii_digit()) {
        auth.uin.as_str()
    } else {
        "0"
    };
    format!(
        "{QQ_MUSICU_URL}?g_tk={g_tk}&g_tk_new_20200303={g_tk_new}&loginUin={login_uin}&hostUin=0&format=json&inCharset=utf8&outCharset=utf-8&notice=0&platform=yqq.json&needNewCode=0"
    )
}

pub(super) async fn qq_musicu_web_write(
    mut body: Value,
    auth: &QQCookieAuth,
    ct: u32,
    g_tk: u64,
    g_tk_new: u64,
) -> Result<Value, String> {
    let mut comm = build_qq_web_comm(auth, ct, &QQ_SESSION_GUID);
    comm["g_tk"] = json!(g_tk);
    comm["g_tk_new_20200303"] = json!(g_tk_new);
    if let Some(obj) = body.as_object_mut() {
        obj.insert("comm".to_string(), comm);
    }
    let url = build_qq_musicu_write_url(auth, g_tk, g_tk_new);
    let mut req = QQ_HTTP
        .post(&url)
        .header("Referer", QQ_REFERER)
        .header("Origin", QQ_ORIGIN)
        .header("Content-Type", "application/json; charset=UTF-8")
        .json(&body);
    if !auth.normalized_cookie.is_empty()
        && !auth.normalized_cookie.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        req = req.header("Cookie", auth.normalized_cookie.as_str());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("QQ 音乐写接口请求失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("QQ 音乐写接口 HTTP {}", resp.status().as_u16()));
    }
    let text = resp
        .text()
        .await
        .map_err(|e| format!("QQ 音乐写接口读取响应失败: {e}"))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("QQ 音乐写接口返回空响应体".to_string());
    }
    serde_json::from_str::<Value>(trimmed)
        .or_else(|_| {
            extract_json_object_from_jsonp(trimmed)
                .ok_or_else(|| "响应不含有效 JSON 对象".to_string())
                .and_then(|s| serde_json::from_str::<Value>(s).map_err(|e| e.to_string()))
        })
        .map_err(|e| format!("QQ 音乐写接口响应解析失败: {e}"))
}

pub(super) async fn qq_musicu_with_comm(
    mut body: Value,
    cookie: Option<&str>,
    comm_overrides: Option<Value>,
) -> Result<Value, String> {
    let auth = cookie.map(parse_qq_cookie_auth).unwrap_or_default();

    let mut comm = json!({
        "ct": 11,
        "cv": 1003006,
        "v": 1003006,
        "os_ver": "12",
        "phonetype": "0",
        "devicelevel": "31",
        "tmeAppID": "qqmusiclight",
        "g_tk": auth.g_tk,
        "g_tk_new_20200303": auth.g_tk
    });
    if !auth.uin.is_empty() {
        comm["uin"] = Value::String(auth.uin.clone());
    }
    if !auth.keyst.is_empty() {
        comm["authst"] = Value::String(auth.keyst.clone());
    }
    if auth.login_type > 0 {
        comm["tmeLoginType"] = json!(auth.login_type);
    }
    if let (Some(base_obj), Some(Value::Object(ov))) = (comm.as_object_mut(), comm_overrides) {
        for (k, v) in ov {
            base_obj.insert(k, v);
        }
    }
    if let Some(obj) = body.as_object_mut() {
        obj.insert("comm".to_string(), comm);
    }

    let mut req = QQ_HTTP
        .post(QQ_MUSICU_URL)
        .header("Referer", QQ_REFERER)
        .header("Origin", QQ_ORIGIN)
        .header("Content-Type", "application/json")
        .json(&body);
    if !auth.normalized_cookie.is_empty()
        && !auth.normalized_cookie.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        req = req.header("Cookie", auth.normalized_cookie.as_str());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("QQ 音乐接口请求失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("QQ 音乐接口 HTTP {}", resp.status().as_u16()));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| format!("QQ 音乐响应解析失败: {e}"))
}

pub(super) async fn qq_musicu(body: Value, cookie: Option<&str>) -> Result<Value, String> {
    qq_musicu_with_comm(body, cookie, None).await
}

// ============================================================================
// Account Verification, VIP Status & Personal Playlists
// ============================================================================

pub(super) fn parse_vip_summary(vip_v2: &Value, vip_login: &Value, uin: &str) -> (bool, i64, String) {
    // 1. `userInfo.VipQueryServer` / `SRFVipQuery_V2` (`data.v_vip_info[]` or map keyed by uin)
    let entry = vip_v2
        .pointer("/data/v_vip_info")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .or_else(|| {
            if !uin.is_empty() {
                vip_v2.pointer(&format!("/data/map_vip_info/{uin}"))
            } else {
                None
            }
        })
        .or_else(|| vip_v2.pointer("/data"));

    if let Some(node) = entry {
        let svip_flag = node
            .get("super_vip")
            .or_else(|| node.get("svip"))
            .or_else(|| node.pointer("/svip_info/flag"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let green_flag = node
            .get("vip")
            .or_else(|| node.get("green_vip"))
            .or_else(|| node.get("year_flag"))
            .or_else(|| node.pointer("/green_vip_info/flag"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let level = node
            .get("vip_level")
            .or_else(|| node.get("level"))
            .or_else(|| node.pointer("/green_vip_info/level"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if svip_flag > 0 {
            let lbl = if level > 0 {
                format!("超级会员 SVIP Lv.{level}")
            } else {
                "超级会员 SVIP".to_string()
            };
            return (true, level, lbl);
        }
        if green_flag > 0 {
            let lbl = if level > 0 {
                format!("绿钻豪华版 Lv.{level}")
            } else {
                "绿钻会员 VIP".to_string()
            };
            return (true, level, lbl);
        }
    }

    // 2. Fallback: `VipLogin.VipLoginInter` / `vip_login_base`
    if let Some(node) = vip_login.pointer("/data") {
        let svip = node.get("svip").and_then(Value::as_i64).unwrap_or(0);
        let vip = node
            .get("vip")
            .or_else(|| node.get("music_vip"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let level = node.get("level").and_then(Value::as_i64).unwrap_or(0);
        if svip > 0 {
            return (true, level, "超级会员 SVIP".to_string());
        }
        if vip > 0 {
            return (true, level, "绿钻会员 VIP".to_string());
        }
    }

    (false, 0, String::new())
}

pub(super) fn evaluate_qq_account_profile(
    auth: &QQCookieAuth,
    musicu_res: Result<Value, String>,
    legacy_res: Result<Value, String>,
) -> Result<QQAccountProfile, String> {
    let has_key = auth.has_auth();

    let (musicu_json, legacy_json) = match (musicu_res, legacy_res) {
        (Err(me), Err(_)) => return Err(me),
        (Err(me), Ok(leg)) => {
            let leg_code = leg.get("code").and_then(Value::as_i64);
            if has_key {
                if leg_code.is_some_and(|c| c == 1000 || c == 2000 || c == 4000) {
                    return Ok(QQAccountProfile {
                        logged_in: false,
                        uin: auth.uin.clone(),
                        encrypt_uin: auth.encrypt_uin.clone(),
                        nickname: auth.uin.clone(),
                        login_type: auth.login_type,
                        message: "QQ 音乐登录态已失效或 Cookie 无效，请重新从 y.qq.com 复制完整 Cookie"
                            .to_string(),
                        ..Default::default()
                    });
                }
                return Err(me);
            }
            (Value::Null, leg)
        }
        (Ok(mj), leg_res) => (mj, leg_res.unwrap_or(Value::Null)),
    };

    let header_base = musicu_json
        .pointer("/header/data/Info/BaseInfo")
        .or_else(|| musicu_json.pointer("/header/data/base_info"))
        .unwrap_or(&Value::Null);

    let encrypt_uin = header_base
        .get("EncryptedUin")
        .or_else(|| header_base.get("encrypt_uin"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| (!auth.encrypt_uin.is_empty()).then(|| auth.encrypt_uin.clone()))
        .or_else(|| {
            legacy_json
                .pointer("/data/creator/encrypt_uin")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_default();

    let nick = header_base
        .get("Name")
        .or_else(|| header_base.get("nick"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            legacy_json
                .pointer("/data/creator/nick")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(&auth.uin)
        .to_string();

    let avatar_url = header_base
        .get("Avatar")
        .and_then(Value::as_str)
        .or_else(|| {
            legacy_json
                .pointer("/data/creator/headpic")
                .and_then(Value::as_str)
        })
        .map(upgrade_https)
        .filter(|s| !s.is_empty());

    let (parsed_is_vip, parsed_vip_level, parsed_vip_label) = parse_vip_summary(
        musicu_json.get("vip_v2").unwrap_or(&Value::Null),
        musicu_json.get("vip_login").unwrap_or(&Value::Null),
        &auth.uin,
    );

    let logged_in = if !has_key {
        false
    } else {
        let musicu_code = musicu_json.get("code").and_then(Value::as_i64).unwrap_or(-1);
        let vip_login_code = musicu_json.pointer("/vip_login/code").and_then(Value::as_i64);
        let vip_login_data = musicu_json
            .pointer("/vip_login/data")
            .and_then(Value::as_object);
        let vip_login_zero_uin = vip_login_data.and_then(|o| o.get("uin")).is_some_and(|u| {
            u.as_i64() == Some(0)
                || u.as_str().map(str::trim) == Some("")
                || u.as_str().map(str::trim) == Some("0")
        });
        let vip_login_rejected = vip_login_code.is_some_and(|c| c != 0)
            || vip_login_data
                .and_then(|o| o.get("ret"))
                .and_then(Value::as_i64)
                .is_some_and(|r| r != 0)
            || vip_login_zero_uin;
        let vip_login_ok = vip_login_code == Some(0)
            && !vip_login_rejected
            && vip_login_data.is_some_and(|o| !o.is_empty());

        let vip_v2_code = musicu_json.pointer("/vip_v2/code").and_then(Value::as_i64);
        let vip_v2_ok = vip_v2_code == Some(0)
            && (parsed_is_vip
                || musicu_json
                    .pointer("/vip_v2/data/v_vip_info")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
                || musicu_json
                    .pointer("/vip_v2/data/map_vip_info")
                    .and_then(Value::as_object)
                    .is_some_and(|m| !m.is_empty()));

        let header_code = musicu_json.pointer("/header/code").and_then(Value::as_i64);
        let header_ok = header_code == Some(0)
            && (header_base
                .get("Name")
                .or_else(|| header_base.get("nick"))
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
                || header_base
                    .get("EncryptedUin")
                    .or_else(|| header_base.get("encrypt_uin"))
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty()));

        let legacy_code = legacy_json.get("code").and_then(Value::as_i64);
        let legacy_rejected = legacy_code.is_some_and(|c| c == 1000 || c == 2000 || c == 4000);
        let legacy_authed = legacy_code == Some(0)
            && legacy_json
                .pointer("/data/creator/nick")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            && legacy_json
                .pointer("/data/mymusic")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());

        musicu_code == 0
            && !vip_login_rejected
            && (vip_login_ok
                || (vip_login_code.is_none()
                    && !legacy_rejected
                    && ((header_ok && vip_v2_ok) || legacy_authed)))
    };

    let (is_vip, vip_level, vip_label) = if logged_in {
        (parsed_is_vip, parsed_vip_level, parsed_vip_label)
    } else {
        (false, 0, String::new())
    };

    let acct_tag = if auth.login_type == 1 { "微信" } else { "QQ" };
    let status = if logged_in && is_vip && !vip_label.is_empty() {
        format!("已连接：{nick} ({acct_tag} {} · {vip_label})", auth.uin)
    } else if logged_in {
        format!("已连接：{nick} ({acct_tag} {} · 已携带鉴权 Key)", auth.uin)
    } else if has_key {
        "QQ 音乐登录态已失效或 Cookie 无效，请重新扫码登录或从 y.qq.com 复制完整 Cookie".to_string()
    } else {
        format!(
            "已识别账号：{nick} ({acct_tag} {} · 缺少 qm_keyst/qqmusic_key，请使用扫码登录或复制 Network 完整请求 Cookie)",
            auth.uin
        )
    };

    Ok(QQAccountProfile {
        logged_in,
        uin: auth.uin.clone(),
        encrypt_uin,
        nickname: nick,
        avatar_url,
        is_vip,
        vip_level,
        vip_label,
        login_type: auth.login_type,
        message: status,
    })
}

pub(super) fn build_user_playlists_initial(
    auth: &QQCookieAuth,
    musicu_json: &Value,
    legacy_json: &Value,
) -> (Vec<QQCard>, HashSet<String>) {
    let mut out = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    // 1. Liked Songs (`mymusic[0]` with non-zero id, or virtual `qq-liked` dirid=201 whenever `auth.has_auth()`)
    let mut added_liked = false;
    if let Some(fav) = legacy_json.pointer("/data/mymusic/0") {
        if let Some(id) = json_u64(fav.get("id").unwrap_or(&Value::Null)).filter(|&x| x > 0) {
            let id_s = id.to_string();
            let num = fav.get("num0").and_then(json_u64).unwrap_or(0);
            let pic = fav
                .get("laypic")
                .and_then(Value::as_str)
                .map(upgrade_https)
                .filter(|s| !s.is_empty());
            seen_ids.insert(id_s.clone());
            out.push(QQCard {
                id: id_s,
                kind: "qq-playlist".to_string(),
                title: "我喜欢 (QQ音乐)".to_string(),
                subtitle: format!("{num} 首喜爱歌曲"),
                description: String::new(),
                artwork_url: pic,
                badge: Some("我喜欢".to_string()),
                item_count: u32::try_from(num).ok(),
                ..Default::default()
            });
            added_liked = true;
        }
    }
    if !added_liked && auth.has_auth() {
        let num = legacy_json
            .pointer("/data/mymusic/0/num0")
            .and_then(json_u64)
            .unwrap_or(0);
        let pic = legacy_json
            .pointer("/data/mymusic/0/laypic")
            .and_then(Value::as_str)
            .map(upgrade_https)
            .filter(|s| !s.is_empty());
        out.push(QQCard {
            id: "201".to_string(),
            kind: "qq-liked".to_string(),
            title: "我喜欢 (QQ音乐)".to_string(),
            subtitle: if num > 0 {
                format!("{num} 首喜爱歌曲")
            } else {
                "红心喜爱歌曲".to_string()
            },
            description: String::new(),
            artwork_url: pic,
            badge: Some("我喜欢".to_string()),
            item_count: (num > 0).then(|| u32::try_from(num).ok()).flatten(),
            ..Default::default()
        });
    }

    // 2. Created playlists from modern `GetPlaylistByUin`
    if let Some(arr) = musicu_json
        .pointer("/created/data/v_playlist")
        .or_else(|| musicu_json.pointer("/created/data/list"))
        .and_then(Value::as_array)
    {
        for item in arr {
            let dir_id = item.get("dirId").and_then(json_u64).unwrap_or(0);
            if dir_id == 201 || dir_id == 202 {
                continue;
            }
            let Some(id) = item
                .get("tid")
                .or_else(|| item.get("dissid"))
                .and_then(json_string_id)
            else {
                continue;
            };
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            let title = strip_html_em_tags(
                item.get("dirName")
                    .or_else(|| item.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("QQ 自建歌单"),
            );
            let cnt = item
                .get("songNum")
                .or_else(|| item.get("songnum"))
                .and_then(json_u64)
                .unwrap_or(0);
            let sub = if cnt > 0 {
                format!("自建歌单 · {cnt} 首")
            } else {
                "自建歌单".to_string()
            };
            let pic = item
                .get("picUrl")
                .or_else(|| item.get("picurl"))
                .and_then(Value::as_str)
                .map(upgrade_https)
                .filter(|s| !s.is_empty());
            out.push(QQCard {
                id,
                kind: "qq-playlist".to_string(),
                title,
                subtitle: sub,
                description: String::new(),
                artwork_url: pic,
                badge: Some("自建歌单".to_string()),
                item_count: u32::try_from(cnt).ok(),
                ..Default::default()
            });
        }
    }

    (out, seen_ids)
}

pub async fn verify_account_profile(raw_cookie: &str) -> Result<QQAccountProfile, String> {
    let trimmed = raw_cookie.trim();
    if trimmed.is_empty() {
        return Ok(QQAccountProfile {
            logged_in: false,
            message: "未配置 QQ 音乐账号（游客模式可浏览全站巅峰榜/歌单；可在设置扫码登录或粘贴完整 Cookie）"
                .to_string(),
            ..Default::default()
        });
    }
    let auth = parse_qq_cookie_auth(trimmed);
    if auth.uin.is_empty() {
        return Ok(QQAccountProfile {
            logged_in: false,
            message: "未从 Cookie 中解析到 uin / euin 字段，请使用扫码登录或从 y.qq.com 复制完整 Cookie"
                .to_string(),
            ..Default::default()
        });
    }
    if auth.keyst.is_empty() {
        return Ok(QQAccountProfile {
            logged_in: false,
            uin: auth.uin.clone(),
            encrypt_uin: auth.encrypt_uin.clone(),
            nickname: auth.uin.clone(),
            login_type: auth.login_type,
            message: "Cookie 缺少关键鉴权字段 qm_keyst / qqmusic_key（document.cookie 会省略 HttpOnly Cookie），请使用扫码登录或在开发者工具 Network 请求头中复制完整 Cookie"
                .to_string(),
            ..Default::default()
        });
    }

    let host_uin = if !auth.encrypt_uin.is_empty() {
        auth.encrypt_uin.clone()
    } else {
        auth.uin.clone()
    };

    // Run modern musicu.fcg VIP + HomepageHeader batch alongside legacy profile endpoint concurrently.
    let musicu_payload = json!({
        "header": {
            "module": "music.UnifiedHomepage.UnifiedHomepageSrv",
            "method": "GetHomepageHeader",
            "param": {"uin": host_uin, "IsQueryTabDetail": 1}
        },
        "vip_v2": {
            "module": "userInfo.VipQueryServer",
            "method": "SRFVipQuery_V2",
            "param": {"uin_list": [auth.uin]}
        },
        "vip_login": {
            "module": "VipLogin.VipLoginInter",
            "method": "vip_login_base",
            "param": {}
        }
    });
    let web_comm = build_qq_web_comm(&auth, 24, &QQ_SESSION_GUID);
    let safe_ck = safe_qq_cookie_header(Some(trimmed));
    let numeric_uin = auth.uin.bytes().all(|b| b.is_ascii_digit());
    let legacy_url = format!(
        "https://c.y.qq.com/rsc/fcgi-bin/fcg_get_profile_homepage.fcg?cid=205360838&userid={}&reqfrom=1&format=json",
        auth.uin
    );

    let musicu_fut = qq_musicu_with_exact_comm(musicu_payload, safe_ck.as_deref(), web_comm);
    let legacy_fut = async {
        if !numeric_uin {
            return Err("non-numeric euin skipped legacy endpoint".to_string());
        }
        let mut req = QQ_HTTP.get(&legacy_url).header("Referer", QQ_REFERER);
        if let Some(ck) = safe_ck.as_deref() {
            req = req.header("Cookie", ck);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("验证 QQ 音乐账号失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("验证 QQ 音乐账号 HTTP {}", resp.status().as_u16()));
        }
        resp.json::<Value>()
            .await
            .map_err(|e| format!("解析 QQ 主页信息失败: {e}"))
    };
    let (musicu_res, legacy_res) = tokio::join!(musicu_fut, legacy_fut);
    evaluate_qq_account_profile(&auth, musicu_res, legacy_res)
}

pub async fn verify_account(raw_cookie: &str) -> Result<QQAccountInfo, String> {
    verify_account_profile(raw_cookie)
        .await
        .map(QQAccountProfile::into_account_info)
}

/// Fetches the user's QQ Music playlists combining Liked Songs (`dirid=201`), Created playlists
/// (`PlaylistBaseRead.GetPlaylistByUin`), and Collected/Favorited playlists
/// (`PlaylistFavRead.CgiGetPlaylistFavInfo`), with legacy `fcg_get_profile_homepage.fcg` fallback.
pub async fn fetch_user_playlists(raw_cookie: &str) -> Result<Vec<QQCard>, String> {
    let auth = parse_qq_cookie_auth(raw_cookie);
    if auth.uin.is_empty() {
        return Ok(Vec::new());
    }
    let safe_ck = safe_qq_cookie_header(Some(raw_cookie));

    let fav_uin = if !auth.encrypt_uin.is_empty() {
        auth.encrypt_uin.clone()
    } else {
        auth.uin.clone()
    };

    let musicu_payload = json!({
        "created": {
            "module": "music.musicasset.PlaylistBaseRead",
            "method": "GetPlaylistByUin",
            "param": {"uin": auth.uin}
        },
        "faved": {
            "module": "music.musicasset.PlaylistFavRead",
            "method": "CgiGetPlaylistFavInfo",
            "param": {"uin": fav_uin, "offset": 0, "size": 100}
        }
    });
    let legacy_url = format!(
        "https://c.y.qq.com/rsc/fcgi-bin/fcg_get_profile_homepage.fcg?cid=205360838&userid={}&reqfrom=1&format=json",
        auth.uin
    );

    let web_comm = build_qq_web_comm(&auth, 24, &QQ_SESSION_GUID);
    let musicu_fut = qq_musicu_with_exact_comm(musicu_payload, safe_ck.as_deref(), web_comm);
    let legacy_fut = async {
        let mut req = QQ_HTTP.get(&legacy_url).header("Referer", QQ_REFERER);
        if let Some(ck) = safe_ck.as_deref() {
            req = req.header("Cookie", ck);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("获取 QQ 个人歌单失败: {e}"))?;
        resp.json::<Value>()
            .await
            .map_err(|e| format!("解析歌单失败: {e}"))
    };
    let (musicu_res, legacy_res) = tokio::join!(musicu_fut, legacy_fut);
    let musicu_json = musicu_res.unwrap_or(Value::Null);
    let legacy_json = legacy_res.unwrap_or(Value::Null);

    record_user_playlist_dir_mappings(&auth.uin, &musicu_json, &legacy_json);

    let (mut out, mut seen_ids) = build_user_playlists_initial(&auth, &musicu_json, &legacy_json);

    // 3. Legacy `mydiss/list` supplement (deduped)
    if let Some(arr) = legacy_json
        .pointer("/data/mydiss/list")
        .and_then(Value::as_array)
    {
        for item in arr {
            let Some(id) = item.get("dissid").and_then(json_string_id) else {
                continue;
            };
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            let title = strip_html_em_tags(
                item.get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("QQ 歌单"),
            );
            let sub = item
                .get("subtitle")
                .and_then(Value::as_str)
                .unwrap_or("自建歌单")
                .to_string();
            let pic = item
                .get("picurl")
                .and_then(Value::as_str)
                .map(upgrade_https)
                .filter(|s| !s.is_empty());
            out.push(QQCard {
                id,
                kind: "qq-playlist".to_string(),
                title,
                subtitle: sub,
                description: String::new(),
                artwork_url: pic,
                badge: Some("自建歌单".to_string()),
                ..Default::default()
            });
        }
    }

    // 4. Collected / Favorited playlists from `CgiGetPlaylistFavInfo`
    //    If cookie lacked `euin` and legacy endpoint gave `encrypt_uin`, retry fav list once!
    let mut fav_arr_opt = musicu_json
        .pointer("/faved/data/v_list")
        .or_else(|| musicu_json.pointer("/faved/data/list"))
        .and_then(Value::as_array)
        .cloned();
    if fav_arr_opt.as_ref().is_none_or(Vec::is_empty) && auth.encrypt_uin.is_empty() {
        if let Some(euin) = legacy_json
            .pointer("/data/creator/encrypt_uin")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let fav_payload = json!({
                "faved": {
                    "module": "music.musicasset.PlaylistFavRead",
                    "method": "CgiGetPlaylistFavInfo",
                    "param": {"uin": euin, "offset": 0, "size": 100}
                }
            });
                if let Ok(fj) = qq_musicu_with_exact_comm(
                    fav_payload,
                    safe_ck.as_deref(),
                    build_qq_web_comm(&auth, 24, &QQ_SESSION_GUID),
                )
                .await
                {
                    record_user_playlist_dir_mappings(&auth.uin, &fj, &Value::Null);
                    fav_arr_opt = fj
                        .pointer("/faved/data/v_list")
                        .or_else(|| fj.pointer("/faved/data/list"))
                        .and_then(Value::as_array)
                        .cloned();
                }
        }
    }

    if let Some(arr) = fav_arr_opt {
        for item in arr {
            let Some(id) = item
                .get("tid")
                .or_else(|| item.get("dissid"))
                .or_else(|| item.get("id"))
                .and_then(json_string_id)
            else {
                continue;
            };
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            let title = strip_html_em_tags(
                item.get("name")
                    .or_else(|| item.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("收藏歌单"),
            );
            let cnt = item
                .get("songnum")
                .or_else(|| item.get("songNum"))
                .and_then(json_u64)
                .unwrap_or(0);
            let creator = item
                .get("nickname")
                .or_else(|| item.pointer("/creator/nick"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let sub = match (!creator.is_empty(), cnt > 0) {
                (true, true) => format!("{creator} · {cnt} 首"),
                (true, false) => format!("by {creator}"),
                (false, true) => format!("收藏歌单 · {cnt} 首"),
                (false, false) => "收藏歌单".to_string(),
            };
            let pic = item
                .get("logo")
                .or_else(|| item.get("picurl"))
                .or_else(|| item.get("picUrl"))
                .and_then(Value::as_str)
                .map(upgrade_https)
                .filter(|s| !s.is_empty());
            out.push(QQCard {
                id,
                kind: "qq-playlist".to_string(),
                title,
                subtitle: sub,
                description: String::new(),
                artwork_url: pic,
                badge: Some("收藏歌单".to_string()),
                item_count: u32::try_from(cnt).ok(),
                ..Default::default()
            });
        }
    }

    Ok(out)
}

// ============================================================================
// Listening History (Cloud Recent Play) & Personalized Collections
// ============================================================================

/// Pure parser for `music.musicasset.PlayRecentlyRead` / `GetPlayRecentlyInfo` responses.
pub fn parse_qq_recent_plays_response(json: &Value, limit: usize) -> Vec<PlayHistoryEntry> {
    let data = json
        .pointer("/recent/data")
        .or_else(|| json.pointer("/recent_play/data"))
        .or_else(|| json.get("data"))
        .unwrap_or(json);

    let list_opt = data
        .get("songList")
        .or_else(|| data.get("songlist"))
        .or_else(|| data.get("tracks"))
        .or_else(|| data.get("list"))
        .or_else(|| data.get("v_list"))
        .and_then(Value::as_array);

    let Some(arr) = list_opt else {
        return Vec::new();
    };

    let cap = limit.max(1);
    let mut out = Vec::with_capacity(arr.len().min(cap));
    let mut seen: HashSet<String> = HashSet::with_capacity(arr.len().min(cap));

    for item in arr {
        if out.len() >= cap {
            break;
        }
        let song_node = item
            .get("songInfo")
            .or_else(|| item.get("song_info"))
            .or_else(|| item.get("track_info"))
            .or_else(|| item.get("song"))
            .unwrap_or(item);
        let Some(track) = parse_qq_song_modern(song_node, None) else {
            continue;
        };
        if !seen.insert(track.id.clone()) {
            continue;
        }

        let raw_ts = item
            .get("playTime")
            .or_else(|| item.get("play_time"))
            .or_else(|| item.get("lastPlayTime"))
            .or_else(|| item.get("last_play_time"))
            .or_else(|| item.get("time"))
            .or_else(|| item.get("timestamp"))
            .and_then(json_u64);

        let (played_at_unix, played_at_ms) = match raw_ts {
            Some(ts) if ts >= 1_000_000_000_000 => (Some(ts / 1000), Some(ts as i64)),
            Some(ts) if ts > 0 => (Some(ts), Some((ts as i64).saturating_mul(1000))),
            _ => (None, None),
        };

        let play_count = item
            .get("playCount")
            .or_else(|| item.get("play_count"))
            .or_else(|| item.get("cnt"))
            .and_then(json_u64)
            .filter(|&n| n > 0);

        let subtitle_badge = play_count.map(|c| format!("播放 {c} 次"));

        out.push(PlayHistoryEntry {
            track,
            played_at_unix,
            played_at_ms,
            progress_sec: None,
            play_count,
            score: None,
            reason: None,
            subtitle_badge,
            context_kind: None,
            context_id: None,
            context_title: None,
        });
    }

    out
}

/// Fetches the logged-in user's cloud recent plays (`music.musicasset.PlayRecentlyRead.GetPlayRecentlyInfo`).
/// Gracefully returns an empty bundle with a friendly note in guest mode so `arch-ui` can merge local history.
pub async fn fetch_recent_plays(
    cookie: Option<&str>,
    limit: usize,
) -> Result<PlayHistoryBundle, String> {
    let auth = cookie.map(parse_qq_cookie_auth).unwrap_or_default();
    if !auth.has_auth() {
        return Ok(PlayHistoryBundle {
            recent_tracks: Vec::new(),
            recent_containers: Vec::new(),
            top_week: Vec::new(),
            top_all_time: Vec::new(),
            supports_cloud_history: true,
            supports_top_rank: false,
            note: Some(
                "粘贴 QQ 音乐登录 Cookie 可同步云端最近播放，当前仅显示本机听歌记录".to_string(),
            ),
        });
    }

    let payload = json!({
        "recent": {
            "module": "music.musicasset.PlayRecentlyRead",
            "method": "GetPlayRecentlyInfo",
            "param": {}
        }
    });
    let web_comm = json!({ "ct": 24, "cv": 0 });
    let json = qq_musicu_with_comm(payload, cookie, Some(web_comm)).await?;
    let recent_code = json
        .pointer("/recent/code")
        .and_then(Value::as_i64)
        .unwrap_or(-1);
    let recent_tracks = parse_qq_recent_plays_response(&json, limit.clamp(1, 500));

    let note = if recent_code == 1000 {
        Some("QQ 音乐登录态已过期，请重新粘贴 Cookie 以同步云端最近播放".to_string())
    } else if recent_tracks.is_empty() {
        Some("云端暂无最近播放记录，将与本机听歌记录合并展示".to_string())
    } else {
        None
    };

    Ok(PlayHistoryBundle {
        recent_tracks,
        recent_containers: Vec::new(),
        top_week: Vec::new(),
        top_all_time: Vec::new(),
        supports_cloud_history: true,
        supports_top_rank: false,
        note,
    })
}

/// Fetches QQ Music's personalized "Daily 30" (`dirid=202` via `music.srfDissInfo.DissInfo.CgiGetDiss`).
pub async fn fetch_daily_30(cookie: Option<&str>) -> Result<QQDetail, String> {
    let auth = cookie.map(parse_qq_cookie_auth).unwrap_or_default();
    if !auth.has_auth() {
        return Err("每日 30 首需要登录 QQ 音乐账号（请在设置粘贴 Cookie）".to_string());
    }

    let mut param = json!({
        "disstid": 0,
        "dirid": 202,
        "tag": true,
        "song_begin": 0,
        "song_num": 50,
        "userinfo": true,
        "orderlist": true
    });
    if !auth.encrypt_uin.is_empty() {
        param["enc_host_uin"] = Value::String(auth.encrypt_uin.clone());
    }

    let payload = json!({
        "pl": {
            "module": "music.srfDissInfo.DissInfo",
            "method": "CgiGetDiss",
            "param": param
        }
    });
    let json = qq_musicu(payload, cookie).await?;
    let page = parse_qq_playlist_page(&json);
    if page.tracks.is_empty() {
        return Err(
            "未获取到每日 30 首（请确认 QQ 音乐 Cookie 包含有效 qm_keyst 且未过期）".to_string(),
        );
    }

    let dir = json.pointer("/pl/data/dirinfo").unwrap_or(&Value::Null);
    let desc = strip_html_em_tags(
        dir.get("desc")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("每日依据你的听歌口味智能定制 30 首好歌"),
    );
    let art = dir
        .get("picurl")
        .and_then(Value::as_str)
        .map(upgrade_https)
        .filter(|s| !s.is_empty())
        .or_else(|| page.tracks.first().and_then(|t| t.artwork_url.clone()));
    let total = page.tracks.len();

    Ok(QQDetail {
        id: "202".to_string(),
        kind: "qq-daily".to_string(),
        title: "每日 30 首".to_string(),
        subtitle: format!("QQ 音乐 · {total} 首专属推荐"),
        description: desc,
        artwork_url: art,
        tracks: page.tracks,
        total_track_count: Some(total),
        ..Default::default()
    })
}

/// Fetches the user's "Liked Songs" (`dirid=201`) with full 5,000-track pagination.
pub async fn fetch_liked_songs(cookie: &str) -> Result<QQDetail, String> {
    let auth = parse_qq_cookie_auth(cookie);
    if !auth.has_auth() {
        return Err("查看「我喜欢」需要登录 QQ 音乐账号（请在设置粘贴 Cookie）".to_string());
    }

    let ck_owned = if !auth.normalized_cookie.is_empty() {
        auth.normalized_cookie.clone()
    } else {
        cookie.trim().to_string()
    };
    let euin = auth.encrypt_uin.clone();

    let make_diss_payload = |song_begin: usize, song_num: usize, include_meta: bool| {
        let mut p = json!({
            "disstid": 0,
            "dirid": 201,
            "tag": include_meta,
            "song_begin": song_begin,
            "song_num": song_num,
            "userinfo": include_meta,
            "orderlist": true
        });
        if !euin.is_empty() {
            p["enc_host_uin"] = Value::String(euin.clone());
        }
        json!({
            "pl": {
                "module": "music.srfDissInfo.DissInfo",
                "method": "CgiGetDiss",
                "param": p
            }
        })
    };

    let first_json = qq_musicu(make_diss_payload(0, QQ_PLAYLIST_PAGE_SIZE, true), Some(&ck_owned)).await?;
    let first_page = parse_qq_playlist_page(&first_json);

    if first_page.tracks.is_empty() {
        // Fallback: resolve numeric liked playlist ID via `fetch_user_playlists` and paginate via `uniform_get_Dissinfo`
        if let Ok(pls) = fetch_user_playlists(&ck_owned).await {
            if let Some(liked) = pls
                .into_iter()
                .find(|p| p.kind == "qq-playlist" && p.badge.as_deref() == Some("我喜欢"))
            {
                let mut det =
                    fetch_playlist_detail_by_id(&liked.id, "我喜欢 (QQ音乐)", Some(&ck_owned))
                        .await?;
                det.kind = "qq-liked".to_string();
                return Ok(det);
            }
        }
        return Err("未获取到 QQ 音乐「我喜欢」曲目（请检查 Cookie 是否有效）".to_string());
    }

    let dir = first_json
        .pointer("/pl/data/dirinfo")
        .unwrap_or(&Value::Null);
    let art = dir
        .get("picurl")
        .and_then(Value::as_str)
        .map(upgrade_https)
        .filter(|s| !s.is_empty())
        .or_else(|| first_page.tracks.first().and_then(|t| t.artwork_url.clone()));
    let total_hint = first_page.total_song_num;

    let ck_for_pages = ck_owned.clone();
    let euin_for_pages = auth.encrypt_uin.clone();
    let tracks = paginate_qq_playlist_pages_with_fetcher(
        first_page,
        QQ_PLAYLIST_PAGE_SIZE,
        QQ_PLAYLIST_MAX_TRACKS,
        move |song_begin, song_num| {
            let ck = ck_for_pages.clone();
            let eu = euin_for_pages.clone();
            async move {
                let mut p = json!({
                    "disstid": 0,
                    "dirid": 201,
                    "tag": false,
                    "song_begin": song_begin,
                    "song_num": song_num,
                    "userinfo": false,
                    "orderlist": true
                });
                if !eu.is_empty() {
                    p["enc_host_uin"] = Value::String(eu);
                }
                let page_payload = json!({
                    "pl": {
                        "module": "music.srfDissInfo.DissInfo",
                        "method": "CgiGetDiss",
                        "param": p
                    }
                });
                let page_json = match qq_musicu(page_payload.clone(), Some(&ck)).await {
                    Ok(v) => v,
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(150)).await;
                        qq_musicu(page_payload, Some(&ck)).await?
                    }
                };
                Ok(parse_qq_playlist_page(&page_json))
            }
        },
    )
    .await;

    let count = tracks.len();
    Ok(QQDetail {
        id: "201".to_string(),
        kind: "qq-liked".to_string(),
        title: "我喜欢 (QQ音乐)".to_string(),
        subtitle: format!("QQ 音乐 · {count} 首喜爱歌曲"),
        description: "你的 QQ 音乐红心喜爱曲库".to_string(),
        artwork_url: art,
        tracks,
        total_track_count: total_hint.or(Some(count)),
        ..Default::default()
    })
}

/// Fetches personalized "Guess You Like" radar tracks (`music.radioProxy.MbTrackRadioSvr.get_radio_track`,
/// `id=99`) across `rounds` deduplicated batches, falling back to public radio `199` when unauthenticated.
pub async fn fetch_guess_radar_tracks(
    cookie: Option<&str>,
    rounds: usize,
) -> Result<Vec<AgentTrackInput>, String> {
    let auth = cookie.map(parse_qq_cookie_auth).unwrap_or_default();
    if !auth.has_auth() {
        return fetch_legacy_radio_tracks("199", cookie).await;
    }

    let n_rounds = rounds.clamp(1, 5);
    let mut tracks = Vec::with_capacity(n_rounds * 5);
    let mut seen_mids: HashSet<String> = HashSet::new();
    let mut seen_numeric_ids: Vec<u64> = Vec::new();

    for _ in 0..n_rounds {
        let payload = json!({
            "guess": {
                "module": "music.radioProxy.MbTrackRadioSvr",
                "method": "get_radio_track",
                "param": {
                    "id": 99,
                    "num": 5,
                    "from": 0,
                    "scene": 0,
                    "song_ids": seen_numeric_ids
                }
            }
        });
        let Ok(json) = qq_musicu(payload, cookie).await else {
            break;
        };
        let code = json
            .pointer("/guess/code")
            .and_then(Value::as_i64)
            .unwrap_or(-1);
        if code != 0 {
            break;
        }
        let Some(arr) = json
            .pointer("/guess/data/tracks")
            .and_then(Value::as_array)
        else {
            break;
        };
        let mut added = 0usize;
        for v in arr {
            if let Some(num_id) = v.get("id").and_then(json_u64).filter(|&x| x > 0) {
                if !seen_numeric_ids.contains(&num_id) {
                    seen_numeric_ids.push(num_id);
                }
            }
            if let Some(tr) = parse_qq_song_modern(v, None) {
                if seen_mids.insert(tr.id.clone()) {
                    tracks.push(tr);
                    added += 1;
                }
            }
        }
        if added == 0 {
            break;
        }
    }

    if tracks.is_empty() {
        return fetch_legacy_radio_tracks("199", cookie).await;
    }
    Ok(tracks)
}

// ============================================================================
// Playlist & Favorite Write Helpers (Web `musicu.fcg` + Legacy CGI Dual-Path)
// ============================================================================

pub(super) const QQ_LEGACY_ADD2SONGDIR_URL: &str =
    "https://c.y.qq.com/splcloud/fcgi-bin/fcg_music_add2songdir.fcg";
pub(super) const QQ_LEGACY_DELBATCHSONG_URL: &str =
    "https://c.y.qq.com/qzone/fcg-bin/fcg_music_delbatchsong.fcg";

#[derive(Clone, Debug, Default)]
pub(super) struct UserPlaylistDirCache {
    /// `(uin, tid) -> dir_id` for user-owned playlists (including Liked Songs `dir_id = 201`).
    pub(super) tid_to_dir: HashMap<(String, u64), u64>,
    /// `(uin, dir_id) -> tid` for user-owned playlists.
    pub(super) dir_to_tid: HashMap<(String, u64), u64>,
    /// `(uin, tid)` for read-only collected/favorited playlists created by other users.
    pub(super) faved_tids: HashSet<(String, u64)>,
}

pub(super) static QQ_USER_PLAYLIST_DIRS: Lazy<RwLock<UserPlaylistDirCache>> =
    Lazy::new(|| RwLock::new(UserPlaylistDirCache::default()));

/// Extracts `(dir_id, tid)` pairs for user-owned playlists and `tid`s for read-only collected
/// playlists from `GetPlaylistByUin`, `CgiGetPlaylistFavInfo`, and `fcg_get_profile_homepage.fcg`.
pub(super) fn extract_user_playlist_dir_mappings(
    musicu_json: &Value,
    legacy_json: &Value,
) -> (Vec<(u64, u64)>, HashSet<u64>) {
    let mut owned: Vec<(u64, u64)> = Vec::new();
    let mut faved: HashSet<u64> = HashSet::new();

    if let Some(arr) = musicu_json
        .pointer("/created/data/v_playlist")
        .or_else(|| musicu_json.pointer("/created/data/list"))
        .and_then(Value::as_array)
    {
        for item in arr {
            let dir_id = item
                .get("dirId")
                .or_else(|| item.get("dirid"))
                .and_then(json_u64)
                .unwrap_or(0);
            let tid = item
                .get("tid")
                .or_else(|| item.get("dissid"))
                .and_then(json_u64)
                .unwrap_or(0);
            if dir_id > 0 && tid > 0 {
                owned.push((dir_id, tid));
            }
        }
    }

    if let Some(liked_tid) = legacy_json
        .pointer("/data/mymusic/0/id")
        .and_then(json_u64)
        .filter(|&id| id > 0)
    {
        owned.push((201, liked_tid));
    }

    if let Some(arr) = legacy_json
        .pointer("/data/mydiss/list")
        .and_then(Value::as_array)
    {
        for item in arr {
            let dir_id = item
                .get("dirid")
                .or_else(|| item.get("dirId"))
                .and_then(json_u64)
                .unwrap_or(0);
            let tid = item
                .get("dissid")
                .or_else(|| item.get("tid"))
                .and_then(json_u64)
                .unwrap_or(0);
            if dir_id > 0 && tid > 0 {
                owned.push((dir_id, tid));
            }
        }
    }

    if let Some(arr) = musicu_json
        .pointer("/faved/data/v_list")
        .or_else(|| musicu_json.pointer("/faved/data/list"))
        .and_then(Value::as_array)
    {
        for item in arr {
            if let Some(tid) = item
                .get("tid")
                .or_else(|| item.get("dissid"))
                .or_else(|| item.get("id"))
                .and_then(json_u64)
                .filter(|&id| id > 0)
            {
                faved.insert(tid);
            }
        }
    }

    (owned, faved)
}

pub(super) fn record_user_playlist_dir_mappings(uin: &str, musicu_json: &Value, legacy_json: &Value) {
    let clean_uin = uin.trim();
    if clean_uin.is_empty() {
        return;
    }
    let (owned, faved) = extract_user_playlist_dir_mappings(musicu_json, legacy_json);
    if owned.is_empty() && faved.is_empty() {
        return;
    }
    if let Ok(mut guard) = QQ_USER_PLAYLIST_DIRS.write() {
        let uin_owned = clean_uin.to_string();
        for (dir_id, tid) in owned {
            guard.tid_to_dir.insert((uin_owned.clone(), tid), dir_id);
            guard.dir_to_tid.insert((uin_owned.clone(), dir_id), tid);
            guard.faved_tids.remove(&(uin_owned.clone(), tid));
        }
        for tid in faved {
            if !guard.tid_to_dir.contains_key(&(uin_owned.clone(), tid)) {
                guard.faved_tids.insert((uin_owned.clone(), tid));
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct QQWriteSongRef {
    pub(super) song_id: u64,
    pub(super) song_mid: String,
    pub(super) song_type: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum QQWriteOutcome {
    Success,
    AlreadyExists,
    AuthExpired {
        code: i64,
        msg: String,
    },
    Rejected {
        code: i64,
        data_code: i64,
        subcode: i64,
        msg: String,
    },
}

#[inline]
pub(super) fn normalize_qq_write_song_type(read_type: i64) -> i64 {
    match read_type {
        0 | 1 | 13 => 0,
        5 | 111 | 112 | 113 => read_type,
        _ => 1,
    }
}

/// Extracts the outermost balanced `{ ... }` JSON object from raw JSON, JSONP (`callback({...})`),
/// or legacy HTML `<script>frameElement.callback({...});</script>` responses.
pub(super) fn extract_json_object_from_jsonp(raw: &str) -> Option<&str> {
    let bytes = raw.as_bytes();
    let start = bytes.iter().position(|&b| b == b'{')?;
    let mut depth: i32 = 0;
    let mut in_str = false;
    let mut escaped = false;
    for (idx, &b) in bytes[start..].iter().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return raw.get(start..start + idx + 1);
                }
            }
            _ => {}
        }
    }
    None
}

pub(super) fn is_qq_auth_expired_code_or_msg(code: i64, subcode: i64, msg: &str) -> bool {
    if matches!(
        code,
        1000 | 1001 | 2000 | 4000 | -1000 | 104003 | 100001
    ) || matches!(subcode, 1000 | 1001 | 2000 | 4000 | -1000)
    {
        return true;
    }
    let low = msg.to_ascii_lowercase();
    low.contains("login")
        || low.contains("cookie")
        || low.contains("not auth")
        || low.contains("unauth")
        || low.contains("expired")
        || msg.contains("未登录")
        || msg.contains("重新登录")
        || msg.contains("登录态")
        || msg.contains("登录已过期")
        || msg.contains("请先登录")
}

pub(super) fn is_qq_duplicate_track_code_or_msg(code: i64, data_code: i64, subcode: i64, msg: &str) -> bool {
    if matches!(code, 80092 | 200105)
        || matches!(data_code, 80092 | 200105)
        || matches!(subcode, 80092 | 200105)
    {
        return true;
    }
    let low = msg.to_ascii_lowercase();
    low.contains("already exist")
        || low.contains("duplicate")
        || msg.contains("已存在")
        || msg.contains("已经存在")
        || msg.contains("已添加")
        || msg.contains("重复添加")
}

pub(super) fn build_qq_playlist_write_musicu_payload(
    dir_id: u64,
    tid: u64,
    refs: &[QQWriteSongRef],
    add: bool,
) -> Value {
    let v_song_info: Vec<Value> = refs
        .iter()
        .filter(|r| r.song_id > 0)
        .map(|r| {
            let mut item = json!({
                "songId": r.song_id,
                "songType": normalize_qq_write_song_type(r.song_type)
            });
            if !r.song_mid.is_empty() {
                item["songMid"] = Value::String(r.song_mid.clone());
            }
            item
        })
        .collect();
    let method = if add { "AddSonglist" } else { "DelSonglist" };
    json!({
        "op": {
            "module": "music.musicasset.PlaylistDetailWrite",
            "method": method,
            "param": {
                "dirId": dir_id,
                "tid": tid,
                "bFmtUtf8": true,
                "v_songInfo": v_song_info
            }
        }
    })
}

pub(super) fn parse_qq_playlist_write_musicu_response(res: &Value, add: bool) -> QQWriteOutcome {
    let top_code = res.get("code").and_then(Value::as_i64).unwrap_or(0);
    let op_node = res.get("op").unwrap_or(&Value::Null);
    let op_code = op_node
        .get("code")
        .and_then(Value::as_i64)
        .unwrap_or(if top_code != 0 { top_code } else { -1 });
    let subcode = op_node
        .get("subcode")
        .or_else(|| op_node.pointer("/data/subcode"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let data_code = op_node
        .pointer("/data/code")
        .or_else(|| op_node.pointer("/data/retCode"))
        .or_else(|| op_node.pointer("/data/ret"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let msg = op_node
        .pointer("/data/msg")
        .or_else(|| op_node.pointer("/data/errtip"))
        .or_else(|| op_node.pointer("/data/errMsg"))
        .or_else(|| op_node.get("msg"))
        .or_else(|| res.get("msg"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();

    if add && is_qq_duplicate_track_code_or_msg(op_code, data_code, subcode, &msg) {
        return QQWriteOutcome::AlreadyExists;
    }

    let failed_list_non_empty = op_node
        .pointer("/data/v_failedSongInfo")
        .or_else(|| op_node.pointer("/data/v_failSongInfo"))
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty());

    if top_code == 0 && op_code == 0 && data_code == 0 && !failed_list_non_empty {
        return QQWriteOutcome::Success;
    }

    let primary_code = if top_code != 0 {
        top_code
    } else if op_code != 0 {
        op_code
    } else {
        data_code
    };
    if is_qq_auth_expired_code_or_msg(primary_code, subcode, &msg)
        || is_qq_auth_expired_code_or_msg(data_code, subcode, &msg)
    {
        return QQWriteOutcome::AuthExpired {
            code: primary_code,
            msg,
        };
    }

    QQWriteOutcome::Rejected {
        code: if top_code != 0 { top_code } else { op_code },
        data_code,
        subcode,
        msg,
    }
}

pub(super) fn build_qq_add2songdir_form(
    auth: &QQCookieAuth,
    dir_id: u64,
    refs: &[QQWriteSongRef],
    g_tk: u64,
    g_tk_new: u64,
) -> Option<Vec<(&'static str, String)>> {
    let mids: Vec<&str> = refs
        .iter()
        .map(|r| r.song_mid.trim())
        .filter(|m| !m.is_empty() && !m.bytes().all(|b| b.is_ascii_digit()))
        .collect();
    if mids.is_empty() {
        return None;
    }
    let typelist = vec!["13"; mids.len()].join(",");
    let midlist = mids.join(",");
    let uin = if !auth.uin.is_empty() && auth.uin.bytes().all(|b| b.is_ascii_digit()) {
        auth.uin.clone()
    } else {
        "0".to_string()
    };
    Some(vec![
        ("loginUin", uin.clone()),
        ("hostUin", "0".to_string()),
        ("format", "json".to_string()),
        ("inCharset", "utf8".to_string()),
        ("outCharset", "utf-8".to_string()),
        ("notice", "0".to_string()),
        ("platform", "yqq.post".to_string()),
        ("needNewCode", "0".to_string()),
        ("uin", uin),
        ("midlist", midlist),
        ("typelist", typelist),
        ("dirid", dir_id.to_string()),
        ("addtype", String::new()),
        ("formsender", "4".to_string()),
        ("source", "153".to_string()),
        ("r2", "0".to_string()),
        ("r3", "1".to_string()),
        ("utf8", "1".to_string()),
        ("g_tk", g_tk.to_string()),
        ("g_tk_new_20200303", g_tk_new.to_string()),
    ])
}

pub(super) fn build_qq_delbatchsong_form(
    auth: &QQCookieAuth,
    dir_id: u64,
    refs: &[QQWriteSongRef],
    g_tk: u64,
    g_tk_new: u64,
) -> Option<Vec<(&'static str, String)>> {
    let ids: Vec<String> = refs
        .iter()
        .filter(|r| r.song_id > 0)
        .map(|r| r.song_id.to_string())
        .collect();
    if ids.is_empty() {
        return None;
    }
    let types = vec!["3"; ids.len()].join(",");
    let uin = if !auth.uin.is_empty() && auth.uin.bytes().all(|b| b.is_ascii_digit()) {
        auth.uin.clone()
    } else {
        "0".to_string()
    };
    Some(vec![
        ("loginUin", uin.clone()),
        ("hostUin", "0".to_string()),
        ("format", "json".to_string()),
        ("inCharset", "utf8".to_string()),
        ("outCharset", "utf-8".to_string()),
        ("notice", "0".to_string()),
        ("platform", "yqq.post".to_string()),
        ("needNewCode", "0".to_string()),
        ("uin", uin),
        ("dirid", dir_id.to_string()),
        ("ids", ids.join(",")),
        ("source", "103".to_string()),
        ("types", types),
        ("formsender", "4".to_string()),
        ("flag", "2".to_string()),
        ("from", "3".to_string()),
        ("utf8", "1".to_string()),
        ("g_tk", g_tk.to_string()),
        ("g_tk_new_20200303", g_tk_new.to_string()),
    ])
}

pub(super) fn parse_qq_legacy_write_response(body: &str, add: bool) -> QQWriteOutcome {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return QQWriteOutcome::Rejected {
            code: -1,
            data_code: 0,
            subcode: 0,
            msg: "空响应体".to_string(),
        };
    }
    let parsed = serde_json::from_str::<Value>(trimmed).or_else(|_| {
        extract_json_object_from_jsonp(trimmed)
            .ok_or_else(|| "非 JSON/JSONP 响应".to_string())
            .and_then(|s| serde_json::from_str::<Value>(s).map_err(|e| e.to_string()))
    });
    let Ok(json) = parsed else {
        return QQWriteOutcome::Rejected {
            code: -1,
            data_code: 0,
            subcode: 0,
            msg: "无法解析 QQ 音乐旧接口响应".to_string(),
        };
    };

    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    let subcode = json.get("subcode").and_then(Value::as_i64).unwrap_or(0);
    let msg = json
        .get("msg")
        .or_else(|| json.get("message"))
        .or_else(|| json.get("tips"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();

    if code == 0 {
        return QQWriteOutcome::Success;
    }
    if add && (code == 2 || is_qq_duplicate_track_code_or_msg(code, 0, subcode, &msg)) {
        return QQWriteOutcome::AlreadyExists;
    }
    if is_qq_auth_expired_code_or_msg(code, subcode, &msg) {
        return QQWriteOutcome::AuthExpired { code, msg };
    }
    QQWriteOutcome::Rejected {
        code,
        data_code: 0,
        subcode,
        msg,
    }
}

pub(super) fn format_qq_write_error(outcome: &QQWriteOutcome, add: bool) -> String {
    let action = if add {
        "添加歌曲到 QQ 音乐歌单"
    } else {
        "从 QQ 音乐歌单移除歌曲"
    };
    match outcome {
        QQWriteOutcome::Success | QQWriteOutcome::AlreadyExists => String::new(),
        QQWriteOutcome::AuthExpired { code, msg } => {
            if msg.is_empty() {
                format!("{action}失败：QQ 音乐登录态已过期或 Cookie 无效 (code={code})，请重新扫码登录或更新 Cookie")
            } else {
                format!("{action}失败：QQ 音乐登录态已过期或 Cookie 无效 (code={code}: {msg})，请重新扫码登录或更新 Cookie")
            }
        }
        QQWriteOutcome::Rejected {
            code,
            data_code,
            subcode,
            msg,
        } => {
            let mut detail = format!("code={code}");
            if *data_code != 0 {
                detail.push_str(&format!(", data_code={data_code}"));
            }
            if *subcode != 0 {
                detail.push_str(&format!(", subcode={subcode}"));
            }
            if !msg.is_empty() {
                format!("{action}失败 ({detail}): {msg}")
            } else if *code == 80105 || *data_code == 80105 {
                format!("{action}失败 ({detail})：服务端拒绝该写请求（可能需重新扫码登录或刷新 Cookie）")
            } else {
                format!("{action}失败 ({detail})")
            }
        }
    }
}

/// Resolves `(song_id, song_mid, song_type)` refs for a list of song mids or numeric song IDs
/// using Web-`comm` `get_song_detail_yqq` with `UniformRuleCtrl.CgiGetTrackInfo` fallback.
pub(super) async fn resolve_song_write_refs(
    song_mids: &[String],
    auth: &QQCookieAuth,
) -> Result<Vec<QQWriteSongRef>, String> {
    let mut payload_map = serde_json::Map::new();
    let mut ordered: Vec<(usize, QQWriteSongRef)> = Vec::new();
    let mut mid_queries: Vec<(usize, String, String)> = Vec::new();
    let mut id_queries: Vec<(usize, String, u64)> = Vec::new();

    for (idx, raw) in song_mids.iter().enumerate() {
        let cleaned = strip_qq_id(raw);
        if cleaned.is_empty() {
            continue;
        }
        if cleaned.bytes().all(|b| b.is_ascii_digit()) {
            if let Some(id_num) = cleaned.parse::<u64>().ok().filter(|&n| n > 0) {
                let key = format!("id_{idx}");
                payload_map.insert(
                    key.clone(),
                    json!({
                        "module": "music.pf_song_detail_svr",
                        "method": "get_song_detail_yqq",
                        "param": {"song_id": id_num}
                    }),
                );
                id_queries.push((idx, key, id_num));
                continue;
            }
        }
        let key = format!("s_{idx}");
        payload_map.insert(
            key.clone(),
            json!({
                "module": "music.pf_song_detail_svr",
                "method": "get_song_detail_yqq",
                "param": {"song_mid": cleaned}
            }),
        );
        mid_queries.push((idx, key, cleaned));
    }

    let mut unresolved_mids: Vec<(usize, String)> = Vec::new();

    if !payload_map.is_empty() {
        let (_, new_gtk) = compute_qq_gtk_pair(auth);
        let res = qq_musicu_web_write(Value::Object(payload_map), auth, 24, new_gtk, new_gtk)
            .await
            .or_else(|_| Err(()))
            .ok();

        for (idx, key, id_num) in id_queries {
            let mut mid = String::new();
            let mut st = 0i64;
            if let Some(ti) = res
                .as_ref()
                .and_then(|r| r.pointer(&format!("/{key}/data/track_info")))
            {
                mid = ti
                    .get("mid")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                st = ti.get("type").and_then(Value::as_i64).unwrap_or(0);
            }
            ordered.push((
                idx,
                QQWriteSongRef {
                    song_id: id_num,
                    song_mid: mid,
                    song_type: normalize_qq_write_song_type(st),
                },
            ));
        }

        for (idx, key, orig_mid) in mid_queries {
            if let Some(ti) = res
                .as_ref()
                .and_then(|r| r.pointer(&format!("/{key}/data/track_info")))
            {
                if let Some(sid) = ti.get("id").and_then(json_u64).filter(|&n| n > 0) {
                    let st = ti.get("type").and_then(Value::as_i64).unwrap_or(0);
                    let canonical_mid = ti
                        .get("mid")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&orig_mid)
                        .to_string();
                    ordered.push((
                        idx,
                        QQWriteSongRef {
                            song_id: sid,
                            song_mid: canonical_mid,
                            song_type: normalize_qq_write_song_type(st),
                        },
                    ));
                    continue;
                }
            }
            unresolved_mids.push((idx, orig_mid));
        }
    }

    // Fallback resolution via `music.trackInfo.UniformRuleCtrl / CgiGetTrackInfo`
    if !unresolved_mids.is_empty() {
        let mids_only: Vec<String> = unresolved_mids.iter().map(|(_, m)| m.clone()).collect();
        let types_only: Vec<i64> = vec![0; mids_only.len()];
        let fallback_payload = json!({
            "tracks": {
                "module": "music.trackInfo.UniformRuleCtrl",
                "method": "CgiGetTrackInfo",
                "param": {
                    "types": types_only,
                    "mids": mids_only
                }
            }
        });
        let (_, new_gtk) = compute_qq_gtk_pair(auth);
        let mut resolved_map: HashMap<String, (u64, i64)> = HashMap::new();
        if let Ok(fb) =
            qq_musicu_web_write(fallback_payload, auth, 24, new_gtk, new_gtk).await
        {
            if let Some(arr) = fb.pointer("/tracks/data/tracks").and_then(Value::as_array) {
                for item in arr {
                    let mid = item
                        .get("mid")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    let sid = item.get("id").and_then(json_u64).unwrap_or(0);
                    let st = item.get("type").and_then(Value::as_i64).unwrap_or(0);
                    if !mid.is_empty() && sid > 0 {
                        resolved_map.insert(mid.to_string(), (sid, st));
                    }
                }
            }
        }
        for (idx, orig_mid) in unresolved_mids {
            let (sid, st) = resolved_map.get(&orig_mid).copied().unwrap_or((0, 0));
            ordered.push((
                idx,
                QQWriteSongRef {
                    song_id: sid,
                    song_mid: orig_mid,
                    song_type: normalize_qq_write_song_type(st),
                },
            ));
        }
    }

    ordered.sort_by_key(|(idx, _)| *idx);
    Ok(ordered.into_iter().map(|(_, r)| r).collect())
}

/// Resolves a writable `(dir_id, tid)` pair for `PlaylistDetailWrite` and legacy CGI endpoints.
/// When callers pass `dir_id = 0, tid = <playlist_tid>`, resolves the user's real `dirId` from
/// cache or live `GetPlaylistByUin` + `fcg_get_profile_homepage.fcg`, and rejects read-only
/// collected playlists cleanly.
pub(super) async fn resolve_writable_playlist_target(
    dir_id: u64,
    tid: u64,
    auth: &QQCookieAuth,
) -> Result<(u64, u64), String> {
    // Normalize `dir_id == 0, tid == 201` (Liked Songs virtual id)
    if dir_id == 201 || (dir_id == 0 && tid == 201) {
        let cached_tid = if tid > 0 && tid != 201 {
            tid
        } else {
            QQ_USER_PLAYLIST_DIRS
                .read()
                .ok()
                .and_then(|g| g.dir_to_tid.get(&(auth.uin.clone(), 201)).copied())
                .unwrap_or(0)
        };
        return Ok((201, cached_tid));
    }

    if dir_id > 0 {
        let resolved_tid = if tid > 0 {
            tid
        } else {
            QQ_USER_PLAYLIST_DIRS
                .read()
                .ok()
                .and_then(|g| g.dir_to_tid.get(&(auth.uin.clone(), dir_id)).copied())
                .unwrap_or(0)
        };
        return Ok((dir_id, resolved_tid));
    }

    if tid == 0 {
        return Err("无效的 QQ 音乐目标歌单 ID（dirId 与 tid 均为 0）".to_string());
    }

    // 1. Check in-memory user playlist mapping cache first
    if let Ok(guard) = QQ_USER_PLAYLIST_DIRS.read() {
        if let Some(&cached_dir) = guard.tid_to_dir.get(&(auth.uin.clone(), tid)) {
            return Ok((cached_dir, tid));
        }
        if guard.faved_tids.contains(&(auth.uin.clone(), tid)) {
            return Err("该歌单是他人创建的收藏歌单（只读），无法直接添加或移除歌曲".to_string());
        }
    }

    // 2. Cache miss -> live-fetch user's created + favorited playlists to resolve `tid -> dirId`
    let fav_uin = if !auth.encrypt_uin.is_empty() {
        auth.encrypt_uin.clone()
    } else {
        auth.uin.clone()
    };
    let musicu_payload = json!({
        "created": {
            "module": "music.musicasset.PlaylistBaseRead",
            "method": "GetPlaylistByUin",
            "param": {"uin": auth.uin}
        },
        "faved": {
            "module": "music.musicasset.PlaylistFavRead",
            "method": "CgiGetPlaylistFavInfo",
            "param": {"uin": fav_uin, "offset": 0, "size": 100}
        }
    });
    let (_, new_gtk) = compute_qq_gtk_pair(auth);
    let musicu_fut = qq_musicu_web_write(musicu_payload, auth, 24, new_gtk, new_gtk);

    let numeric_uin = !auth.uin.is_empty() && auth.uin.bytes().all(|b| b.is_ascii_digit());
    let legacy_fut = async {
        if !numeric_uin {
            return Err("non-numeric uin".to_string());
        }
        let legacy_url = format!(
            "https://c.y.qq.com/rsc/fcgi-bin/fcg_get_profile_homepage.fcg?cid=205360838&userid={}&reqfrom=1&format=json",
            auth.uin
        );
        let mut req = QQ_HTTP.get(&legacy_url).header("Referer", QQ_REFERER);
        if !auth.normalized_cookie.is_empty()
            && !auth.normalized_cookie.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            req = req.header("Cookie", auth.normalized_cookie.as_str());
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        resp.json::<Value>().await.map_err(|e| e.to_string())
    };

    let (musicu_res, legacy_res) = tokio::join!(musicu_fut, legacy_fut);
    let musicu_json = musicu_res.unwrap_or(Value::Null);
    let legacy_json = legacy_res.unwrap_or(Value::Null);

    let created_code = musicu_json
        .pointer("/created/code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let top_code = musicu_json.get("code").and_then(Value::as_i64).unwrap_or(0);
    let legacy_code = legacy_json.get("code").and_then(Value::as_i64).unwrap_or(0);

    record_user_playlist_dir_mappings(&auth.uin, &musicu_json, &legacy_json);

    if let Ok(guard) = QQ_USER_PLAYLIST_DIRS.read() {
        if let Some(&resolved_dir) = guard.tid_to_dir.get(&(auth.uin.clone(), tid)) {
            return Ok((resolved_dir, tid));
        }
        if guard.faved_tids.contains(&(auth.uin.clone(), tid)) {
            return Err("该歌单是他人创建的收藏歌单（只读），无法直接添加或移除歌曲".to_string());
        }
    }

    if is_qq_auth_expired_code_or_msg(top_code, 0, "")
        || is_qq_auth_expired_code_or_msg(created_code, 0, "")
        || is_qq_auth_expired_code_or_msg(legacy_code, 0, "")
    {
        return Err(
            "QQ 音乐登录态已过期或 Cookie 无效，请重新扫码登录或更新 Cookie 后重试".to_string(),
        );
    }

    Err(format!(
        "未能在当前 QQ 音乐账号的自建歌单中找到目标歌单 (tid={tid})：可能为他人创建的只读歌单、已删除或登录态失效"
    ))
}

pub(super) async fn post_qq_legacy_playlist_write(
    auth: &QQCookieAuth,
    dir_id: u64,
    tid: u64,
    refs: &[QQWriteSongRef],
    add: bool,
    g_tk: u64,
    g_tk_new: u64,
) -> Result<QQWriteOutcome, String> {
    let (base_url, form) = if add {
        let Some(f) = build_qq_add2songdir_form(auth, dir_id, refs, g_tk, g_tk_new) else {
            return Err("缺少有效 songmid，无法使用旧接口添加歌曲".to_string());
        };
        (QQ_LEGACY_ADD2SONGDIR_URL, f)
    } else {
        let Some(f) = build_qq_delbatchsong_form(auth, dir_id, refs, g_tk, g_tk_new) else {
            return Err("缺少有效数字 songId，无法使用旧接口移除歌曲".to_string());
        };
        (QQ_LEGACY_DELBATCHSONG_URL, f)
    };

    let url = format!("{base_url}?g_tk={g_tk}&g_tk_new_20200303={g_tk_new}");
    let referer = if tid > 0 {
        format!("https://y.qq.com/n/yqq/playlist/{tid}.html")
    } else {
        QQ_REFERER.to_string()
    };
    let mut req = QQ_HTTP
        .post(&url)
        .header("Referer", referer)
        .header("Origin", QQ_ORIGIN)
        .header("Content-Type", "application/x-www-form-urlencoded; charset=UTF-8")
        .form(&form);
    if !auth.normalized_cookie.is_empty()
        && !auth.normalized_cookie.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        req = req.header("Cookie", auth.normalized_cookie.as_str());
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("QQ 音乐旧歌单写接口请求失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("QQ 音乐旧歌单写接口 HTTP {}", resp.status().as_u16()));
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("读取 QQ 音乐旧歌单写接口响应失败: {e}"))?;
    Ok(parse_qq_legacy_write_response(&body, add))
}

/// Returns `true` when `raw` clearly belongs to another playback backend (`ne:`, `local:`, `bili:`,
/// `webdav:`, `subsonic:`, `spotify:`) rather than a QQ Music song MID or numeric ID.
pub fn is_qq_foreign_track_id(raw: &str) -> bool {
    let trimmed = raw.trim();
    if let Some((prefix, _)) = trimmed.split_once(':') {
        let p = prefix.to_ascii_lowercase();
        matches!(
            p.as_str(),
            "ne" | "netease" | "kg" | "kugou" | "local" | "bili" | "bilibili" | "webdav" | "subsonic" | "spotify" | "am"
        )
    } else {
        false
    }
}

/// Adds or removes tracks in a user's QQ Music playlist using dual-path authenticated write:
/// 1. Rejects foreign non-QQ track IDs cleanly and resolves real `(dirId, tid)` when callers pass
///    `dir_id = 0, tid = <playlist_id>` (also detecting read-only collected playlists cleanly).
/// 2. Primary: Web `musicu.fcg` (`music.musicasset.PlaylistDetailWrite` `AddSonglist`/`DelSonglist`)
///    with proper `yqq` Web `comm`, `g_tk` / `g_tk_new_20200303`, and WeChat/QQ `tmeLoginType`.
/// 3. Fallback: Alternate Web `comm` + `p_skey`-derived `g_tk` when distinct, then legacy
///    `fcg_music_add2songdir.fcg` / `fcg_music_delbatchsong.fcg` with JSON/JSONP parsing.
/// For "Liked Songs", pass `dir_id = 201, tid = 0` (or call `like_or_unlike_song`).
pub async fn add_or_remove_playlist_tracks(
    dir_id: u64,
    tid: u64,
    song_mids: &[String],
    add: bool,
    cookie: &str,
) -> Result<bool, String> {
    let auth = parse_qq_cookie_auth(cookie);
    if !auth.has_auth() {
        return Err("修改 QQ 音乐歌单需要登录账号（请在设置扫码登录或粘贴含 qm_keyst/qqmusic_key 的完整 Cookie）".to_string());
    }
    if song_mids.is_empty() {
        return Ok(false);
    }
    let filtered_mids: Vec<String> = song_mids
        .iter()
        .filter(|m| !is_qq_foreign_track_id(m))
        .cloned()
        .collect();
    if filtered_mids.is_empty() {
        return Err("当前曲目非 QQ 音乐曲源，无法直接写入 QQ 音乐歌单".to_string());
    }

    let (resolved_dir_id, resolved_tid) =
        resolve_writable_playlist_target(dir_id, tid, &auth).await?;
    let refs = resolve_song_write_refs(&filtered_mids, &auth).await?;
    if refs.is_empty() {
        return Err("未能解析有效的 QQ 音乐歌曲 ID".to_string());
    }

    let (legacy_gtk, new_gtk) = compute_qq_gtk_pair(&auth);
    let has_numeric_ids = refs.iter().any(|r| r.song_id > 0);
    let mut last_outcome: Option<QQWriteOutcome> = None;

    // Stage 1: Modern `musicu.fcg` (`PlaylistDetailWrite`) with clean Web `comm` (`ct=24`)
    if has_numeric_ids {
        let payload =
            build_qq_playlist_write_musicu_payload(resolved_dir_id, resolved_tid, &refs, add);
        match qq_musicu_web_write(payload.clone(), &auth, 24, new_gtk, new_gtk).await {
            Ok(res) => {
                let outcome = parse_qq_playlist_write_musicu_response(&res, add);
                match outcome {
                    QQWriteOutcome::Success | QQWriteOutcome::AlreadyExists => return Ok(true),
                    other => {
                        crate::logger::warn(
                            "qq_api",
                            &format!(
                                "PlaylistDetailWrite primary failed (dirId={resolved_dir_id}, tid={resolved_tid}, add={add}): {other:?}"
                            ),
                        );
                        last_outcome = Some(other);
                    }
                }
            }
            Err(e) => {
                crate::logger::warn("qq_api", &format!("PlaylistDetailWrite primary transport err: {e}"));
            }
        }

        // Stage 2: If `p_skey`-derived `legacy_gtk` differs from `new_gtk`, retry Web `ct=20` with `legacy_gtk`
        if legacy_gtk != new_gtk {
            if let Ok(res) =
                qq_musicu_web_write(payload, &auth, 20, legacy_gtk, new_gtk).await
            {
                let outcome = parse_qq_playlist_write_musicu_response(&res, add);
                match outcome {
                    QQWriteOutcome::Success | QQWriteOutcome::AlreadyExists => return Ok(true),
                    other => {
                        last_outcome = Some(other);
                    }
                }
            }
        }
    }

    // Stage 3: Legacy `c.y.qq.com` form-POST fallback (`fcg_music_add2songdir.fcg` / `fcg_music_delbatchsong.fcg`)
    match post_qq_legacy_playlist_write(
        &auth,
        resolved_dir_id,
        resolved_tid,
        &refs,
        add,
        legacy_gtk,
        new_gtk,
    )
    .await
    {
        Ok(QQWriteOutcome::Success | QQWriteOutcome::AlreadyExists) => return Ok(true),
        Ok(legacy_outcome) => {
            crate::logger::warn(
                "qq_api",
                &format!(
                    "Legacy QQ playlist write fallback failed (dirId={resolved_dir_id}, add={add}): {legacy_outcome:?}"
                ),
            );
            // Prefer explicit AuthExpired over generic Rejection, otherwise surface most specific error
            let best = match (&last_outcome, &legacy_outcome) {
                (Some(QQWriteOutcome::AuthExpired { .. }), _) => last_outcome.unwrap(),
                (_, QQWriteOutcome::AuthExpired { .. }) => legacy_outcome,
                (Some(primary), _) if matches!(primary, QQWriteOutcome::Rejected { code, .. } if *code != -1) => {
                    last_outcome.unwrap()
                }
                _ => legacy_outcome,
            };
            return Err(format_qq_write_error(&best, add));
        }
        Err(legacy_err) => {
            if let Some(outcome) = last_outcome {
                return Err(format_qq_write_error(&outcome, add));
            }
            return Err(legacy_err);
        }
    }
}

/// Hearts or unhearts a QQ Music song (`dir_id = 201`).
pub async fn like_or_unlike_song(
    raw_song_mid: &str,
    like: bool,
    cookie: &str,
) -> Result<bool, String> {
    add_or_remove_playlist_tracks(201, 0, &[raw_song_mid.to_string()], like, cookie).await
}

/// Collects (favorites) or uncollects a QQ Music playlist (`music.musicasset.PlaylistFavWrite`).
pub async fn fav_or_unfav_playlist(
    playlist_id: u64,
    fav: bool,
    cookie: &str,
) -> Result<bool, String> {
    let auth = parse_qq_cookie_auth(cookie);
    if !auth.has_auth() {
        return Err("收藏 QQ 音乐歌单需要登录账号（请在设置扫码登录或粘贴含 qm_keyst/qqmusic_key 的完整 Cookie）".to_string());
    }
    let uin_field = if !auth.encrypt_uin.is_empty() {
        auth.encrypt_uin.clone()
    } else {
        auth.uin.clone()
    };
    let method = if fav {
        "FavPlaylist"
    } else {
        "CancelFavPlaylist"
    };
    let payload = json!({
        "op": {
            "module": "music.musicasset.PlaylistFavWrite",
            "method": method,
            "param": {
                "uin": uin_field,
                "v_playlistId": [playlist_id]
            }
        }
    });
    let (legacy_gtk, new_gtk) = compute_qq_gtk_pair(&auth);
    let res = qq_musicu_web_write(payload, &auth, 24, legacy_gtk, new_gtk).await?;
    let top_code = res.get("code").and_then(Value::as_i64).unwrap_or(0);
    let code = res
        .pointer("/op/code")
        .and_then(Value::as_i64)
        .unwrap_or(if top_code != 0 { top_code } else { -1 });
    let data_code = res
        .pointer("/op/data/code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let msg = res
        .pointer("/op/data/msg")
        .or_else(|| res.pointer("/op/msg"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let failed_empty = res
        .pointer("/op/data/v_failedPlaylistId")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty);
    if top_code == 0 && code == 0 && data_code == 0 && failed_empty {
        Ok(true)
    } else if is_qq_auth_expired_code_or_msg(code, 0, msg)
        || is_qq_auth_expired_code_or_msg(top_code, 0, msg)
    {
        Err(format!(
            "QQ 音乐收藏歌单失败：登录态已过期或 Cookie 无效 (code={code})，请重新扫码登录或更新 Cookie"
        ))
    } else if !msg.is_empty() {
        Err(format!(
            "QQ 音乐收藏歌单操作失败 (code={code}, data_code={data_code}): {msg}"
        ))
    } else {
        Err(format!(
            "QQ 音乐收藏歌单操作失败 (code={code}, data_code={data_code})"
        ))
    }
}

