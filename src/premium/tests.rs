use super::*;
use crate::tests::{fixture, ready, signed_in as fresh_session, Fake};

fn switcher(own: &str, other: &str) -> String {
    let mut list: Value = serde_json::from_str(&fixture("accounts_list")).unwrap();
    let items = list.pointer_mut("/actions/0/updateChannelSwitcherPageAction/page/channelSwitcherPageRenderer/contents").unwrap();
    items[1]["accountItemRenderer"]["unlimitedStatus"] = json!([{"simpleText": own}]);
    items[2]["accountItemRenderer"]["unlimitedStatus"] = json!([{"runs":[{"text":other}]}]);
    list.to_string()
}

fn signed_in() -> InnerTube {
    let yt = fresh_session();
    ready(yt.channels(&Fake::answering(&[(200, &switcher("YouTube Premium", "Premium Lite"))]))).unwrap();
    yt
}

#[test]
fn lite_is_checked_once_before_playback_without_a_channel_list() {
    let yt = fresh_session();
    let standard = fixture("player");
    let http = Fake::answering(&[(200, &switcher("Premium Lite", "YouTube Premium")), (200, &standard), (200, &standard)]);
    let mut premium = Premium::from_cache(12345, "untouched".into());
    for id in ["one", "two"] {
        assert_eq!(ready(premium.player(&yt, &http, id)).unwrap().format.itag, 251);
    }
    let asked = http.asked();
    assert_eq!(asked.len(), 3);
    assert!(asked[0].url.contains("/account/accounts_list"));
    assert!(asked[1..].iter().all(|r| r.header("Cookie").is_none() && r.header("X-YouTube-Client-Name") == Some("101")));
    assert!(premium.saved.as_ref().unwrap().script.is_none());
}

#[test]
fn only_the_chosen_lite_channel_skips_music() {
    let yt = signed_in();
    let http = Fake::answering(&[(200, &fixture("player")), (200, &direct_audio())]);
    let mut premium = Premium::default();
    yt.set_channel(Some("100000000000000000001".into()));
    assert_eq!(ready(premium.player(&yt, &http, "v")).unwrap().format.itag, 251);
    yt.set_channel(None);
    assert_eq!(ready(premium.player(&yt, &http, "v")).unwrap().format.itag, 774);
    let asked = http.asked();
    assert_eq!(asked.len(), 2);
    assert!(asked[0].header("Cookie").is_none());
    assert!(asked[1].url.starts_with("https://music.youtube.com/"));
}

#[test]
fn a_new_account_or_refreshed_channel_list_can_upgrade() {
    let yt = fresh_session();
    let lite = switcher("Premium Lite", "Premium Lite");
    let paid = switcher("YouTube Premium", "YouTube Premium");
    let http = Fake::answering(&[(200, &lite), (200, &fixture("player")), (200, &paid), (200, &direct_audio()), (200, &lite), (200, &paid), (200, &direct_audio())]);
    let mut premium = Premium::default();
    ready(yt.channels(&http)).unwrap();
    assert_eq!(ready(premium.player(&yt, &http, "one")).unwrap().format.itag, 251);
    ready(yt.channels(&http)).unwrap();
    let previous = ready(premium.player(&yt, &http, "two")).unwrap();
    assert_eq!(previous.format.itag, 774);
    ready(yt.channels(&http)).unwrap();
    yt.set_cookies(fresh_session().cookies());
    assert_eq!(ready(premium.player(&yt, &http, "three")).unwrap().format.itag, 774);
    assert_eq!(http.asked().len(), 7);
}

#[test]
fn an_unknown_plan_still_tries_premium() {
    let mut mixed: Value = serde_json::from_str(&switcher("Premium Lite", "Premium Lite")).unwrap();
    let statuses = mixed.pointer_mut("/actions/0/updateChannelSwitcherPageAction/page/channelSwitcherPageRenderer/contents/1/accountItemRenderer/unlimitedStatus").unwrap();
    statuses.as_array_mut().unwrap().push(json!({"simpleText": "Music Premium"}));
    for (status, list) in [(200, fixture("accounts_list")), (200, switcher("Other plan", "Premium Lite")), (200, mixed.to_string()), (503, String::new())] {
        let yt = fresh_session();
        let http = Fake::answering(&[(status, &list), (200, &direct_audio()), (200, &direct_audio())]);
        let mut premium = Premium::default();
        for id in ["one", "two"] {
            assert_eq!(ready(premium.player(&yt, &http, id)).unwrap().format.itag, 774);
        }
        let asked = http.asked();
        assert_eq!(asked.len(), 3);
        assert!(asked[1..].iter().all(|r| r.url.starts_with("https://music.youtube.com/")));
    }
}

fn music(formats: serde_json::Value) -> String {
    json!({"playabilityStatus":{"status":"OK"}, "streamingData":{"adaptiveFormats":formats,"expiresInSeconds":"200"}}).to_string()
}

fn direct_audio() -> String {
    music(json!([
        {"itag":141,"url":"https://r.googlevideo.com/aac","mimeType":"audio/mp4"},
        {"itag":774,"url":"https://r.googlevideo.com/opus","mimeType":"audio/webm; codecs=\"opus\""}
    ]))
}

#[test]
fn direct_audio_needs_only_one_request() {
    let body = direct_audio();
    let http = Fake::answering(&[(200, &body)]);
    let stream = ready(Premium::default().player(&signed_in(), &http, "track")).unwrap();
    assert_eq!(stream.format.itag, 774);
    assert_eq!(http.asked().len(), 1);
    assert!(http.asked()[0].header("Cookie").is_some());
}

#[test]
fn no_premium_uses_the_unsigned_player() {
    let http = Fake::answering(&[(200, &music(json!([]))), (200, &fixture("player"))]);
    let stream = ready(Premium::default().player(&signed_in(), &http, "track")).unwrap();
    assert_eq!(stream.format.itag, 251);
    assert!(http.asked()[1].header("Cookie").is_none());
}

const PLAYER: &str = r#"
var api={};
(function(exports){
    var cfg={signatureTimestamp:24680}, useless="unused UI";
    var MapUrl=function(input){this.data={n:"new-"+input.split("?n=")[1]}};
    exports.proto=MapUrl.prototype;
    exports.proto.set=function(k,v){this.data[k]=v};
    exports.proto.get=function(k){return this.data[k]};
    var sign=function(a,b="",c=""){a=new MapUrl(a);a.set("alr","yes");a.set(b,encodeURIComponent(decodeURIComponent(c).split("").reverse().join("")));return a};
    throw Error("the UI should never run");
})(api);
"#;

fn encrypted() -> String {
    let cipher = form_urlencoded::Serializer::new(String::new())
        .append_pair("url", "https://r.googlevideo.com/media?keep=a%20b&n=input")
        .append_pair("s", "sign+me")
        .append_pair("sp", "sig")
        .finish();
    let mut body: Value = serde_json::from_str(&music(json!([{"itag":774,"mimeType":"audio/webm; codecs=\"opus\"","signatureCipher":cipher}]))).unwrap();
    body["assets"] = json!({"js":"/s/player/test/base.js"});
    body.to_string()
}

#[test]
fn the_prepared_player_survives_a_restart() {
    let yt = signed_in();
    let body = encrypted();
    let http = Fake::answering(&[(200, &body), (200, PLAYER), (200, &body), (200, &body), (200, &body)]);
    let mut premium = Premium::default();
    let one = ready(premium.player(&yt, &http, "one")).unwrap();
    assert_eq!(one.format.url, "https://r.googlevideo.com/media?keep=a%20b&n=new-input&sig=em%2Bngis");
    assert_eq!(ready(premium.player(&yt, &http, "two")).unwrap(), one);
    let (timestamp, code) = premium.cached_player().unwrap();
    assert!(!code.contains("unused UI") && !code.contains("sign+me"));
    let mut restored = Premium::from_cache(timestamp, code.into());
    assert_eq!(ready(restored.player(&yt, &http, "three")).unwrap(), one);
    let asked = http.asked();
    assert_eq!(asked.len(), 5);
    assert_eq!(asked[1].url, "https://www.youtube.com/s/player/test/player_es6.vflset/en_US/base.js");
    assert!(asked[1].headers.is_empty());
    for r in &asked[2..] {
        let request: Value = serde_json::from_str(r.body.as_ref().unwrap()).unwrap();
        assert_eq!(request["playbackContext"]["contentPlaybackContext"]["signatureTimestamp"], 24680);
    }
}

#[test]
fn refusal_steps_down_to_aac_then_standard() {
    let body = direct_audio();
    let http = Fake::answering(&[(200, &body), (200, &fixture("player"))]);
    let yt = signed_in();
    let mut premium = Premium::default();
    let first = ready(premium.player(&yt, &http, "v")).unwrap();
    let next = ready(premium.fallback(&yt, &http, "v", first)).unwrap();
    assert_eq!(next.format.itag, 141);
    let last = ready(premium.fallback(&yt, &http, "v", next)).unwrap();
    assert_eq!(last.format.itag, 251);
    assert_eq!(http.asked().len(), 2);
}

#[test]
fn missing_player_does_not_cost_an_extra_lookup_per_song() {
    let body = encrypted();
    let yt = signed_in();
    for (status, source) in [(500, ""), (200, "broken"), (200, "var t={signatureTimestamp:12};")] {
        let http = Fake::answering(&[(200, &body), (status, source), (200, &fixture("player")), (200, &fixture("player"))]);
        let mut premium = Premium::default();
        for v in ["one", "two"] {
            assert_eq!(ready(premium.player(&yt, &http, v)).unwrap().format.itag, 251);
        }
        assert_eq!(http.asked().len(), 4);
        assert!(premium.cached_player().is_none());
    }
}

#[test]
fn a_bad_cached_transform_is_forgotten() {
    let yt = signed_in();
    let http = Fake::answering(&[(200, &encrypted()), (200, &fixture("player"))]);
    let mut premium = Premium::from_cache(12345, "broken".into());
    assert_eq!(ready(premium.player(&yt, &http, "v")).unwrap().format.itag, 251);
    assert!(premium.cached_player().is_none());
}

#[test]
fn signed_out_never_loads_the_player() {
    let http = Fake::answering(&[(200, &fixture("player"))]);
    let mut premium = Premium::from_cache(12345, "broken".into());
    assert_eq!(ready(premium.player(&InnerTube::default(), &http, "v")).unwrap().format.itag, 251);
    assert_eq!(http.asked().len(), 1);
    assert!(premium.saved.as_ref().unwrap().script.is_none());
}

#[test]
fn a_failed_premium_request_preserves_the_standard_error() {
    let http = Fake::answering(&[(401, ""), (200, &fixture("unplayable")), NO_TV, (401, ""), NO_TV]);
    let yt = signed_in();
    assert!(matches!(ready(Premium::default().player(&yt, &http, "v")), Err(crate::Error::Unplayable(_))));
    assert!(yt.cookies().is_some());
    assert_eq!(http.asked().len(), 5);
}

#[test]
fn direct_opus_defers_ciphered_aac_until_refusal() {
    let body = music(json!([
        {"itag":141,"signatureCipher":"url=https%3A%2F%2Fr.googlevideo.com%2Faac&s=signed","mimeType":"audio/mp4"},
        {"itag":774,"url":"https://r.googlevideo.com/opus","mimeType":"audio/webm; codecs=\"opus\""}
    ]));
    let http = Fake::answering(&[(200, &body), (200, r#"var url="/s/player/test/widget.js""#), (200, PLAYER), (200, &body)]);
    let yt = signed_in();
    let mut premium = Premium::default();
    let stream = ready(premium.player(&yt, &http, "v")).unwrap();
    assert_eq!(stream.format.itag, 774);
    assert_eq!(http.asked().len(), 1);
    let backup = ready(premium.fallback(&yt, &http, "v", stream)).unwrap();
    assert_eq!(backup.format.itag, 141);
    assert_eq!(backup.format.url, "https://r.googlevideo.com/aac?signature=dengis");
    assert_eq!(http.asked().len(), 4);
}

#[test]
fn a_broken_script_still_allows_direct_aac() {
    let body = music(json!([
        {"itag":774,"signatureCipher":"url=https%3A%2F%2Fr.googlevideo.com%2Fopus&s=signed","mimeType":"audio/webm; codecs=\"opus\""},
        {"itag":141,"url":"https://r.googlevideo.com/aac","mimeType":"audio/mp4"}
    ]));
    let http = Fake::answering(&[(200, &body), (500, "")]);
    let stream = ready(Premium::default().player(&signed_in(), &http, "v")).unwrap();
    assert_eq!(stream.format.itag, 141);
    assert_eq!(http.asked().len(), 2);
}

#[test]
fn unchanged_transforms_and_over_budget_scripts_fall_back() {
    for implementation in ["c", "(()=>{while(true){}})()"] {
        let player = PLAYER.replace("encodeURIComponent(decodeURIComponent(c).split(\"\").reverse().join(\"\"))", implementation);
        let body = encrypted();
        let http = Fake::answering(&[(200, &body), (200, &player), (200, &fixture("player"))]);
        let mut premium = Premium::default();
        assert_eq!(ready(premium.player(&signed_in(), &http, "v")).unwrap().format.itag, 251);
        assert!(premium.cached_player().is_none());
    }
}

#[test]
fn the_next_song_can_refresh_after_a_failure() {
    let body = encrypted();
    let http = Fake::answering(&[(200, &body), (503, ""), (200, &fixture("player")), (200, &body), (200, PLAYER), (200, &body)]);
    let yt = signed_in();
    let mut premium = Premium::default();
    assert_eq!(ready(premium.player(&yt, &http, "v")).unwrap().format.itag, 251);
    premium.failed.set(Some(Instant::now() - COOLDOWN));
    assert_eq!(ready(premium.player(&yt, &http, "v2")).unwrap().format.itag, 774);
    assert!(premium.cached_player().is_some());
}

#[test]
fn equivalent_player_builds_produce_the_same_stream() {
    let body = encrypted();
    for (name, variant) in [
        ("quotes", PLAYER.replace('"', "'")),
        ("whitespace", PLAYER.replace("function(", "function (").replace("new MapUrl", "new /* url */ MapUrl").replace("a.set(\"alr\",\"yes\")", "a . set ( 'alr' , 'yes' )")),
        ("timestamp", PLAYER.replace("signatureTimestamp:24680", "'signatureTimestamp' /* days */ : 24680")),
        ("trailing statements", format!("{PLAYER}; void 0;")),
        ("brackets", PLAYER.replace("a.set(", "a['set'](").replace("exports.proto", "exports['proto']").replace("MapUrl.prototype", "MapUrl['prototype']")),
        ("function declaration", PLAYER.replace("var sign=function(", "function makeUrl(")),
        ("extra argument", PLAYER.replace("c=\"\")", "c=\"\", options={})")),
        ("exported builder", PLAYER.replace("var sign=", "exports.build=")),
        ("computed setter", PLAYER.replace("a.set(\"alr\"", "a['se'+'t'](\"alr\"")),
        ("arrow", PLAYER.replace("var sign=function(a,b=\"\",c=\"\")", "const build = (a,b='',c='') => ")),
        ("wrapper", PLAYER.replace("})(api);", "}).call(this, api);")),
        ("comment", format!("/* signatureTimestamp:12345 */\n{PLAYER}")),
        ("unrelated function", PLAYER.replace("throw Error", "var other=function(a,b,c,d){a=new MapUrl(a);a.set(\"alr\",\"yes\");return a};throw Error")),
    ] {
        assert_ne!(variant, PLAYER, "{name}");
        let http = Fake::answering(&[(200, &body), (200, &variant), (200, &body)]);
        let mut premium = Premium::default();
        let stream = ready(premium.player(&signed_in(), &http, "v")).expect(name);
        assert_eq!(stream.format.url, "https://r.googlevideo.com/media?keep=a%20b&n=new-input&sig=em%2Bngis", "{name}");
        assert_eq!(premium.cached_player().map(|(ts, _)| ts), Some(24680), "{name}");
    }
}

#[test]
fn the_player_can_name_methods_through_a_string_table() {
    let source = PLAYER
        .replace("var cfg=", "var names='prototype|set|get'.split('|'); var cfg=")
        .replace("exports.proto=MapUrl.prototype;", "")
        .replace("exports.proto.set", "MapUrl[names[0]][names[1]]")
        .replace("exports.proto.get", "MapUrl[names[0]][names[2]]");
    let (_, code) = script::program(&source).unwrap();
    let js = Script::load(&code).unwrap();
    assert_eq!(js.apply("a+b%", "x"), Some(("%b+a".into(), "new-x".into())));
}

#[test]
fn the_player_can_join_a_cyclic_array() {
    let source = PLAYER.replace("a=new MapUrl(a);", "var parts=[a];parts.push(parts);a=new MapUrl(parts.join(''));");
    let (_, code) = script::program(&source).unwrap();
    let js = Script::load(&code).unwrap();
    assert_eq!(js.apply("abc", "x"), Some(("cba".into(), "new-x".into())));
}

#[test]
fn a_retired_field_is_tried_only_once() {
    let body = direct_audio();
    let http = Fake::answering(&[(400, ""), (200, &body), (200, &body)]);
    let yt = signed_in();
    let mut premium = Premium::default();
    for video in ["one", "two"] {
        assert_eq!(ready(premium.player(&yt, &http, video)).unwrap().format.itag, 774);
    }
    let asked = http.asked();
    assert_eq!(asked.len(), 3);
    assert!(asked[0].header("X-Goog-FieldMask").unwrap().contains("signatureCipher"));
    assert!(asked[1..].iter().all(|r| r.header("X-Goog-FieldMask").is_none() && r.header("Cookie").is_some()));
}

#[test]
fn rate_limits_pause_music_without_discarding_the_player() {
    let yt = signed_in();
    let standard = fixture("player");
    let http = Fake::answering(&[(429, ""), (200, &standard), (200, &standard)]);
    let mut premium = Premium::from_cache(12345, "cached".into());
    for video in ["one", "two"] {
        assert_eq!(ready(premium.player(&yt, &http, video)).unwrap().format.itag, 251);
    }
    assert!(http.asked()[1..].iter().all(|r| r.header("Cookie").is_none()));
    assert_eq!(premium.cached_player(), Some((12345, "cached")));
}

#[test]
fn a_standard_only_song_does_not_hide_the_next_premium_song() {
    let standard = music(json!([{"itag":251,"url":"https://r.googlevideo.com/opus","mimeType":"audio/webm; codecs=\"opus\""}]));
    let http = Fake::answering(&[(200, &standard), (200, &direct_audio()), (200, &fixture("player"))]);
    let yt = signed_in();
    let mut premium = Premium::default();
    let stream = ready(premium.player(&yt, &http, "one")).unwrap();
    assert_eq!(stream.format.itag, 251);
    assert_eq!(http.asked().len(), 1);
    assert_eq!(ready(premium.player(&yt, &http, "two")).unwrap().format.itag, 774);
    assert_eq!(ready(premium.fallback(&yt, &http, "one", stream)).unwrap().format.itag, 251);
    assert!(http.asked()[2].header("Cookie").is_none());
}

#[test]
fn a_weaker_or_indirect_standard_stream_still_uses_the_standard_player() {
    for (itag, url) in [(140, "https://r.googlevideo.com/aac"), (251, "https://r.googlevideo.com/audio?n=input")] {
        let body = music(json!([{"itag":itag,"url":url,"mimeType":"audio/webm"}]));
        let http = Fake::answering(&[(200, &body), (200, &fixture("player"))]);
        let stream = ready(Premium::default().player(&signed_in(), &http, "v")).unwrap();
        assert_eq!(stream.format.itag, 251);
        assert_eq!(http.asked().len(), 2);
    }
}

#[test]
fn direct_opus_leaves_a_saved_player_asleep() {
    let body = music(json!([
        {"itag":141,"url":"https://r.googlevideo.com/aac?n=input","mimeType":"audio/mp4"},
        {"itag":774,"url":"https://r.googlevideo.com/opus","mimeType":"audio/webm; codecs=\"opus\""}
    ]));
    let http = Fake::answering(&[(200, &body)]);
    let mut premium = Premium::from_cache(12345, "untouched".into());
    assert_eq!(ready(premium.player(&signed_in(), &http, "v")).unwrap().format.itag, 774);
    assert_eq!(premium.cached_player(), Some((12345, "untouched")));
}

#[test]
fn an_unusable_duplicate_does_not_hide_a_working_url() {
    let body = music(json!([
        {"itag":774,"mimeType":"audio/webm; codecs=\"opus\""},
        {"itag":774,"url":"https://r.googlevideo.com/opus","mimeType":"audio/webm; codecs=\"opus\""}
    ]));
    let http = Fake::answering(&[(200, &body)]);
    assert_eq!(ready(Premium::default().player(&signed_in(), &http, "v")).unwrap().format.itag, 774);
}

#[test]
fn the_iframe_player_is_discovered_only_once() {
    let mut body: Value = serde_json::from_str(&encrypted()).unwrap();
    body.as_object_mut().unwrap().remove("assets");
    let body = body.to_string();
    let api = r#"var url='https:\/\/www.youtube.com\/s\/player\/abc-123\/widget.js'"#;
    let http = Fake::answering(&[(200, &body), (200, api), (200, PLAYER), (200, &body), (200, &body)]);
    let yt = signed_in();
    let mut premium = Premium::default();
    for video in ["one", "two"] {
        assert_eq!(ready(premium.player(&yt, &http, video)).unwrap().format.itag, 774);
    }
    let asked = http.asked();
    assert_eq!(asked.len(), 5);
    assert_eq!(asked[1].url, "https://www.youtube.com/iframe_api");
    assert_eq!(asked[2].url, "https://www.youtube.com/s/player/abc-123/player_es6.vflset/en_US/base.js");
    assert!(asked[1..3].iter().all(|r| r.headers.is_empty()));
}

fn with_history(body: &str, video: &str) -> String {
    let mut answer: Value = serde_json::from_str(body).unwrap();
    answer["playbackTracking"] = json!({"videostatsPlaybackUrl":{"baseUrl":format!("https://s.youtube.com/api/stats/playback?docid={video}")}});
    answer.to_string()
}

#[test]
fn reporting_reuses_the_playing_and_upcoming_songs_once() {
    let yt = signed_in();
    let http = Fake::answering(&[
        (200, &with_history(&music(json!([])), "first")),
        (200, &fixture("player")),
        (200, &with_history(&direct_audio(), "next")),
        (204, ""),
        (204, ""),
        (200, &with_history("{}", "repeat")),
        (204, ""),
    ]);
    let mut premium = Premium::default();
    assert_eq!(ready(premium.player(&yt, &http, "first")).unwrap().format.itag, 251);
    assert_eq!(ready(premium.player(&yt, &http, "next")).unwrap().format.itag, 774);
    assert_eq!(http.asked().len(), 3);
    for id in ["first", "next", "first"] {
        ready(yt.report_play(&http, id)).unwrap();
    }
    let asked = http.asked();
    assert_eq!(asked.len(), 7);
    assert!(asked[0].header("X-Goog-FieldMask").unwrap().contains("videostatsPlaybackUrl"));
    for (index, id) in [(3, "first"), (4, "next"), (6, "repeat")] {
        assert!(asked[index].url.starts_with(&format!("https://s.youtube.com/api/stats/playback?docid={id}&")));
    }
}

#[test]
fn history_addresses_stay_in_their_session() {
    for change in ["account", "channel", "visitor", "expired"] {
        let yt = signed_in();
        let mut answer: Value = serde_json::from_str(&with_history(&direct_audio(), "old")).unwrap();
        if change == "expired" {
            answer["streamingData"]["expiresInSeconds"] = "0".into();
        }
        let http = Fake::answering(&[(200, &answer.to_string()), (200, &with_history("{}", "fresh")), (204, "")]);
        ready(Premium::default().player(&yt, &http, "song")).unwrap();
        match change {
            "account" => yt.set_cookies(signed_in().cookies()),
            "channel" => yt.set_channel(Some("another".into())),
            "visitor" => yt.set_visitor(Some("another".into())),
            _ => {}
        }
        ready(yt.report_play(&http, "song")).unwrap();
        assert_eq!(http.asked().len(), 3, "{change}");
        assert!(http.asked()[2].url.contains("docid=fresh"));
    }
}

#[test]
fn encrypted_backups_wait_for_refusal_and_need_no_new_request() {
    let mut body: Value = serde_json::from_str(&encrypted()).unwrap();
    let formats = body["streamingData"]["adaptiveFormats"].as_array_mut().unwrap();
    let mut aac = formats[0].clone();
    aac["itag"] = 141.into();
    aac["mimeType"] = "audio/mp4".into();
    formats.push(aac);
    let first = body.to_string();
    let next = first.replace("media", "upcoming");
    let yt = signed_in();
    let http = Fake::answering(&[(200, &first), (200, PLAYER), (200, &first), (200, &next)]);
    let mut premium = Premium::default();
    let one = ready(premium.player(&yt, &http, "one")).unwrap();
    let two = ready(premium.player(&yt, &http, "two")).unwrap();
    for (id, stream, path) in [("one", one, "media"), ("two", two, "upcoming")] {
        assert_eq!(stream.format.itag, 774);
        assert_eq!(stream.formats.len(), 1);
        let backup = ready(premium.fallback(&yt, &http, id, stream)).unwrap();
        assert_eq!(backup.format.itag, 141);
        assert_eq!(backup.format.url, format!("https://r.googlevideo.com/{path}?keep=a%20b&n=new-input&sig=em%2Bngis"));
    }
    assert_eq!(http.asked().len(), 4);
}

#[test]
fn signing_out_or_switching_to_lite_skips_premium_backups() {
    for signed_out in [true, false] {
        let yt = signed_in();
        let http = Fake::answering(&[(200, &direct_audio()), (200, &fixture("player"))]);
        let mut premium = Premium::default();
        let stream = ready(premium.player(&yt, &http, "v")).unwrap();
        if signed_out {
            yt.set_cookies(None);
        } else {
            yt.set_channel(Some("100000000000000000001".into()));
        }
        let next = ready(premium.fallback(&yt, &http, "v", stream)).unwrap();
        assert_eq!(next.format.itag, 251);
        assert!(http.asked()[1].header("Cookie").is_none());
    }
}

const BOT_CHECK: &str = r#"{"playabilityStatus":{"status":"LOGIN_REQUIRED","reason":"Sign in to confirm you’re not a bot"}}"#;

fn lite() -> InnerTube {
    let yt = fresh_session();
    ready(yt.channels(&Fake::answering(&[(200, &switcher("Premium Lite", "Premium Lite"))]))).unwrap();
    // A visitor YouTube knows is not asked twice.
    yt.set_visitor(Some("known".into()));
    yt
}

/// Standard audio whose URLs all need the player's script.
fn encrypted_standard() -> String {
    encrypted().replace("774", "251")
}

const API: &str = r#"var url='https:\/\/www.youtube.com\/s\/player\/abc-123\/widget.js'"#;
/// The television's script out of reach: the account is asked as YouTube Music alone.
const NO_TV: (u16, &str) = (500, "");
const NOT_PLAYED: &str = r#"{"playabilityStatus":{"status":"UNPLAYABLE"}}"#;

/// The television's build of [PLAYER]: names come from a table, read with a value the caller leaves in a slot.
const TV_PLAYER: &str = r#"
var api={};
(function(g){
    g.d='yes{get{alr{set{{prototype'.split("{");
    g.C=[];
    var cfg={signatureTimestamp:24680001}, useless="unused UI";
    var MapUrl=function(input){this.data={n:"tv-"+input.split("?n=")[1]}};
    g.proto=MapUrl.prototype;
    g.proto[g.d[3]]=function(k,v){this.data[k]=v};
    g.proto[g.d[1]]=function(k){return this.data[k]};
    var sign=function(a,b=g.d[4],c=g.d[4]){var e=g.C[7]%6000;g.C[e^5122]=e^885;a=new MapUrl(a);a[g.d[e^5121]](g.d[e^5120],g.d[e^5122]);a[g.d[e^5121]](b,encodeURIComponent(decodeURIComponent(c).split("").reverse().join("")));return a};
    throw Error("the UI should never run");
})(api);
"#;

fn signed(http: &Fake) -> Vec<bool> {
    http.asked().iter().map(|r| r.header("Cookie").is_some()).collect()
}

#[test]
fn a_bot_check_plays_through_the_account_on_every_plan() {
    let free = fresh_session();
    ready(free.channels(&Fake::answering(&[(200, &fixture("accounts_list"))]))).unwrap();
    free.set_visitor(Some("known".into()));
    let body = encrypted_standard();
    for (yt, tried_first) in [(lite(), false), (free, true)] {
        let mut answers = vec![(200, BOT_CHECK), NO_TV, (200, body.as_str()), (200, PLAYER), (200, &body), NO_TV, (200, &body)];
        if tried_first {
            answers.insert(0, (200, &body));
        }
        let http = Fake::answering(&answers);
        let mut premium = Premium::default();
        for id in ["one", "two"] {
            let stream = ready(premium.player(&yt, &http, id)).unwrap();
            assert_eq!((stream.format.itag, stream.format.url.as_str()), (251, "https://r.googlevideo.com/media?keep=a%20b&n=new-input&sig=em%2Bngis"));
        }
        // The second song asks the account at once: the player that takes nori for a bot is not asked again.
        assert_eq!(http.asked().len(), answers.len());
        assert_eq!(signed(&http)[answers.len() - 7..], [false, false, true, false, true, false, true]);
    }
}

#[test]
fn a_blocked_premium_account_keeps_its_quality() {
    let http = Fake::answering(&[NO_TV, (200, &direct_audio())]);
    let mut premium = Premium { blocked_until: Some(Instant::now() + BLOCKED), ..Default::default() };
    assert_eq!(ready(premium.player(&signed_in(), &http, "v")).unwrap().format.itag, 774);
}

#[test]
fn a_bot_check_signed_out_or_without_account_audio_keeps_its_reason() {
    let out = InnerTube::default();
    out.set_visitor(Some("known".into()));
    for (yt, answers) in [(out, vec![(200, BOT_CHECK)]), (lite(), vec![(200, BOT_CHECK), NO_TV, (200, BOT_CHECK), NO_TV])] {
        let http = Fake::answering(&answers);
        assert!(matches!(ready(Premium::default().player(&yt, &http, "v")), Err(e) if e.bot_check()));
        assert_eq!(http.asked().len(), answers.len());
    }
}

/// YouTube serves some videos to the account only: they are "not available" to the standard player.
#[test]
fn a_video_refused_to_the_standard_player_plays_through_the_account() {
    let body = encrypted_standard();
    let http = Fake::answering(&[(200, &fixture("unplayable")), NO_TV, (200, &body), (200, PLAYER), (200, &body), (200, &fixture("player"))]);
    let mut premium = Premium::default();
    let yt = lite();
    for id in ["refused", "next"] {
        assert_eq!(ready(premium.player(&yt, &http, id)).unwrap().format.itag, 251);
    }
    // The refusal was about one video: the next song asks the standard player first again.
    assert_eq!(signed(&http), [false, false, true, false, true, false]);
}

/// The account's URL of a video refused to the standard player is itself refused: the script is read again.
#[test]
fn a_refused_url_of_such_a_video_reads_the_script_again() {
    let body = encrypted_standard();
    let refused = fixture("unplayable");
    for mut premium in [Premium::default(), Premium::aac()] {
        let body = if premium.aac { body.replace("251", "140").replace("audio/webm; codecs=\\\"opus\\\"", "audio/mp4") } else { body.clone() };
        let one = [(200, refused.as_str()), NO_TV, (200, body.as_str()), (200, PLAYER), (200, &body)];
        let http = Fake::answering(&[one, one].concat());
        let yt = lite();
        let first = ready(premium.player(&yt, &http, "v")).unwrap();
        let again = ready(premium.fallback(&yt, &http, "v", first)).unwrap();
        assert_eq!(again.format.itag, if premium.aac { 140 } else { 251 });
        assert_eq!(http.asked().len(), 10);
    }
}

/// AAC only: a Premium account is not asked while the standard player plays, and gives its AAC, not Opus.
#[test]
fn aac_asks_the_account_only_after_a_refusal() {
    let own = music(json!([
        {"itag":774,"url":"https://r.googlevideo.com/opus","mimeType":"audio/webm; codecs=\"opus\""},
        {"itag":140,"url":"https://r.googlevideo.com/aac","mimeType":"audio/mp4; codecs=\"mp4a.40.2\""}
    ]));
    let http = Fake::answering(&[(200, &fixture("player")), (200, &fixture("unplayable")), NO_TV, (200, &own)]);
    let yt = signed_in();
    yt.set_visitor(Some("known".into()));
    let mut premium = Premium::aac();
    assert!(ready(premium.player(&yt, &http, "v")).unwrap().formats.iter().any(|f| f.itag == 140));
    assert_eq!(ready(premium.player(&yt, &http, "refused")).unwrap().format.url, "https://r.googlevideo.com/aac");
    assert_eq!(signed(&http), [false, false, false, true]);
}

#[test]
fn a_video_nobody_is_served_keeps_the_reason() {
    let refused = fixture("unplayable");
    let out = InnerTube::default();
    out.set_visitor(Some("known".into()));
    let refusal = (200, refused.as_str());
    for (yt, answers) in [(out, vec![refusal]), (lite(), vec![refusal, NO_TV, refusal, NO_TV])] {
        let http = Fake::answering(&answers);
        let mut premium = Premium::default();
        assert!(matches!(ready(premium.player(&yt, &http, "v")), Err(Error::Unplayable(_))));
        assert_eq!(http.asked().len(), answers.len());
        assert!(premium.blocked_until.is_none());
    }
}

#[test]
fn the_standard_player_is_used_again_once_it_answers() {
    let http = Fake::answering(&[NO_TV, (200, BOT_CHECK), NO_TV, (200, &fixture("player")), (200, &fixture("player"))]);
    let mut premium = Premium { blocked_until: Some(Instant::now() + BLOCKED), ..Default::default() };
    let yt = lite();
    for id in ["one", "two"] {
        assert_eq!(ready(premium.player(&yt, &http, id)).unwrap().format.itag, 251);
    }
    assert_eq!(signed(&http), [false, true, false, false, false]);
}

/// A 403 on the account's URL reads the script again at once: a pause would leave nothing to play.
#[test]
fn a_refused_account_url_is_resolved_with_a_new_script() {
    let body = encrypted_standard();
    let http = Fake::answering(&[(200, BOT_CHECK), NO_TV, (200, &body), (200, PLAYER), (200, &body), NO_TV, (200, &body), (200, PLAYER), (200, &body), NO_TV, (200, &body)]);
    let yt = lite();
    let mut premium = Premium::default();
    let first = ready(premium.player(&yt, &http, "v")).unwrap();
    assert_eq!(ready(premium.fallback(&yt, &http, "v", first)).unwrap().format.itag, 251);
    assert_eq!(ready(premium.player(&yt, &http, "next")).unwrap().format.itag, 251);
    assert_eq!(http.asked().len(), 11);
}

#[test]
fn a_stale_saved_script_is_replaced_while_blocked() {
    let body = encrypted_standard();
    let http = Fake::answering(&[NO_TV, (200, &body), (200, PLAYER), (200, &body)]);
    let mut premium = Premium { blocked_until: Some(Instant::now() + BLOCKED), ..Premium::from_cache(12345, "broken".into()) };
    assert_eq!(ready(premium.player(&lite(), &http, "v")).unwrap().format.itag, 251);
    assert_eq!(premium.cached_player().unwrap().0, 24680);
}

/// The script is megabytes: one nori cannot read is not downloaded for every song, one that did not
/// arrive is.
#[test]
fn an_unreadable_script_is_not_downloaded_for_every_song() {
    let body = encrypted_standard();
    for (status, source, downloads) in [(200, "broken", 1), (500, "", 2)] {
        let mut answers = Vec::new();
        for song in 0..2 {
            answers.push(NO_TV);
            answers.push((200, body.as_str()));
            if song < downloads {
                answers.push((status, source));
            }
            answers.push((200, BOT_CHECK));
        }
        let http = Fake::answering(&answers);
        let mut premium = Premium { blocked_until: Some(Instant::now() + BLOCKED), ..Default::default() };
        let yt = lite();
        for id in ["one", "two"] {
            assert!(ready(premium.player(&yt, &http, id)).is_err());
        }
        assert_eq!(http.asked().len(), answers.len());
    }
}

/// Audio of an upload at `host`, with the television's advertisement when `ad`.
fn served(host: &str, length: &str, ad: bool) -> String {
    let url = format!("https://{host}.googlevideo.com/media?dur=240.0&lmt=17&n=input");
    let mut body: Value = serde_json::from_str(&music(json!([{"itag":251,"mimeType":"audio/webm; codecs=\"opus\"","contentLength":length,"url":url}]))).unwrap();
    if ad {
        body["adPlacements"] = json!([{"adPlacementRenderer":{
            "config":{"adPlacementConfig":{"kind":"AD_PLACEMENT_KIND_START"}},
            "renderer":{"instreamVideoAdRenderer":{"playerVars":"a=1&length_seconds=6"}}
        }}]);
    }
    body.to_string()
}

fn clients(http: &Fake) -> Vec<String> {
    http.asked().iter().map(|r| r.header("X-YouTube-Client-Name").unwrap_or("-").to_string()).collect()
}

/// YouTube Music refuses a signed-in listener every song until it is sent a script's timestamp, and
/// serves only the first minute after: the television player's URL has the rest once its advertisement is over.
#[test]
fn a_blocked_account_plays_whole_songs_through_the_television() {
    let (web, tv) = (served("web", "4000000", false), served("tv", "4000000", true));
    let http = Fake::answering(&[(200, BOT_CHECK), (200, API), (200, TV_PLAYER), (200, &web), (200, &tv), (200, &web), (200, &tv)]);
    let mut premium = Premium::default();
    let yt = lite();
    for id in ["one", "two"] {
        let stream = ready(premium.player(&yt, &http, id)).unwrap();
        assert_eq!(stream.format.url, "https://tv.googlevideo.com/media?dur=240.0&lmt=17&n=tv-input");
        assert_eq!(stream.opens_in, Duration::from_secs(7));
        assert_eq!(stream.start, Some(crate::Start { url: "https://web.googlevideo.com/media?dur=240.0&lmt=17&n=tv-input".into(), length: 500_000 }));
    }
    assert_eq!(clients(&http), ["101", "-", "-", "67", "7", "67", "7"]);
    let asked = http.asked();
    assert_eq!(asked[2].url, "https://www.youtube.com/s/player/abc-123/player_es6_tcl.vflset/en_US/base.js");
    for r in &asked[3..] {
        assert!(r.header("Cookie").is_some());
        let request: Value = serde_json::from_str(r.body.as_ref().unwrap()).unwrap();
        assert_eq!(request["playbackContext"]["contentPlaybackContext"]["signatureTimestamp"], 24680001);
    }
    // The prepared script survives a restart, with what has to run before it.
    let (timestamp, program) = premium.cached_player().unwrap();
    let mut restored = Premium { blocked_until: Some(Instant::now() + BLOCKED), ..Premium::from_cache(timestamp, program.into()) };
    let http = Fake::answering(&[(200, &web), (200, &tv)]);
    assert!(ready(restored.player(&yt, &http, "three")).unwrap().format.url.ends_with("n=tv-input"));
}

#[test]
fn only_the_same_file_can_start_a_television_song() {
    let (other, tv) = (served("web", "3999999", false), served("tv", "4000000", false));
    for music in [other.as_str(), NOT_PLAYED] {
        let http = Fake::answering(&[(200, API), (200, TV_PLAYER), (200, music), (200, &tv)]);
        let mut premium = Premium { blocked_until: Some(Instant::now() + BLOCKED), ..Default::default() };
        let stream = ready(premium.player(&lite(), &http, "v")).unwrap();
        assert!(stream.format.url.starts_with("https://tv."));
        assert_eq!((stream.start, stream.opens_in), (None, Duration::ZERO));
    }
}

/// A script saved long ago is refused by both players: it is read again once, not for every song.
#[test]
fn an_outdated_television_script_is_read_again() {
    let (_, full) = script::program(TV_PLAYER).unwrap();
    let (web, tv) = (served("web", "4000000", false), served("tv", "4000000", false));
    let http = Fake::answering(&[(200, NOT_PLAYED), (200, NOT_PLAYED), (200, API), (200, TV_PLAYER), (200, &web), (200, &tv), (200, NOT_PLAYED), (200, NOT_PLAYED), (200, BOT_CHECK)]);
    let mut premium = Premium { blocked_until: Some(Instant::now() + BLOCKED), ..Premium::from_cache(11111001, full) };
    let yt = lite();
    assert!(ready(premium.player(&yt, &http, "v")).unwrap().start.is_some());
    assert_eq!(premium.cached_player().unwrap().0, 24680001);
    assert!(ready(premium.player(&yt, &http, "gone")).is_err());
    assert_eq!(http.asked().len(), 9);
}

/// YouTube Music alone would play one minute: the television's script is read again first.
#[test]
fn an_outdated_script_only_the_television_refuses_is_read_again() {
    let (_, full) = script::program(TV_PLAYER).unwrap();
    let (web, tv) = (served("web", "4000000", false), served("tv", "4000000", false));
    let http = Fake::answering(&[(200, &web), (200, NOT_PLAYED), (200, API), (200, TV_PLAYER), (200, &tv), (200, &web), (200, NOT_PLAYED)]);
    let mut premium = Premium { blocked_until: Some(Instant::now() + BLOCKED), ..Premium::from_cache(11111001, full) };
    let yt = lite();
    assert!(ready(premium.player(&yt, &http, "v")).unwrap().format.url.starts_with("https://tv."));
    assert!(ready(premium.player(&yt, &http, "music only")).unwrap().format.url.starts_with("https://web."));
    assert_eq!(http.asked().len(), 7);
}

/// The television's builds come with their names in one text or in a list.
#[test]
fn the_television_player_can_list_its_names() {
    let list = TV_PLAYER.replace(r#"'yes{get{alr{set{{prototype'.split("{")"#, r#"["yes","get","alr","set","","prototype"]"#);
    for source in [TV_PLAYER, &list] {
        let (timestamp, program) = script::program(source).unwrap();
        assert_eq!(timestamp, 24680001);
        assert_eq!(Script::load(&program).unwrap().apply("abc", "x"), Some(("cba".into(), "tv-x".into())));
    }
    // A slot that can never hold the key gives no player.
    assert!(script::program(&TV_PLAYER.replace("%6000", "%600")).is_none());
}

/// A request takes one poll to answer. Count the HTTP waits separately from the requests.
fn rounds(premium: &mut Premium, yt: &InnerTube, http: &Fake) -> (Stream, usize) {
    use std::{future::Future, task::{Context, Poll, Waker}};
    struct Delayed<'a>(&'a Fake);
    impl Http for Delayed<'_> {
        type Error = ();
        async fn send(&self, request: Request) -> Result<crate::Response, ()> {
            let response = self.0.send(request).await;
            crate::tests::yield_once().await;
            response
        }
    }
    let wire = Delayed(http);
    let mut resolve = std::pin::pin!(premium.player(yt, &wire, "song"));
    for waits in 0..15 {
        if let Poll::Ready(result) = resolve.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return (result.unwrap(), waits);
        }
    }
    panic!("still waiting for the song")
}

#[test]
fn the_two_account_players_share_one_wait() {
    let (web, tv) = (served("web", "4000000", false), served("tv", "4000000", true));
    let http = Fake::answering(&[(200, BOT_CHECK), (200, API), (200, TV_PLAYER), (200, &web), (200, &tv), (200, &web), (200, &tv)]);
    let mut premium = Premium::default();
    let yt = lite();
    let (first, cold) = rounds(&mut premium, &yt, &http);
    let (next, warm) = rounds(&mut premium, &yt, &http);
    assert!(first.start.is_some() && next.start.is_some());
    assert_eq!(clients(&http), ["101", "-", "-", "67", "7", "67", "7"]);
    assert_eq!((cold, warm), (4, 1));

    let http = Fake::answering(&[
        (200, &fixture("accounts_list")), (200, NOT_PLAYED), (200, BOT_CHECK),
        (200, API), (200, TV_PLAYER), (200, &web), (200, &tv),
    ]);
    let (song, cold) = rounds(&mut Premium::default(), &fresh_session(), &http);
    assert!(song.start.is_some());
    assert_eq!(cold, 6);
    assert_eq!(clients(&http), ["1", "67", "101", "-", "-", "67", "7"]);
}

#[test]
fn a_reopened_player_uses_the_music_answer_it_already_has() {
    let (_, program) = script::program(TV_PLAYER).unwrap();
    let mut premium = Premium::from_cache(24680001, program);
    let web = served("web", "4000000", false);
    let tv = served("tv", "4000000", true);
    let http = Fake::answering(&[(200, &web), (200, BOT_CHECK), (200, &tv)]);
    let (first, waits) = rounds(&mut premium, &signed_in(), &http);
    assert_eq!((clients(&http), waits), (vec!["67".to_string(), "101".into(), "7".into()], 3));
    assert!(first.start.is_some());
}

#[test]
fn two_unauthorized_players_check_the_session_before_replacing_the_script() {
    let (_, program) = script::program(TV_PLAYER).unwrap();
    for status in [401, 429] {
        let yt = lite();
        let http = Fake::answering(&[(200, BOT_CHECK), (401, ""), (401, ""), (401, ""), (status, "")]);
        let mut premium = Premium::from_cache(24680001, program.clone());
        let err = ready(premium.player(&yt, &http, "v")).unwrap_err();
        assert_eq!(matches!(err, Error::SignedOut), status == 401);
        assert_eq!(yt.cookies().is_some(), status != 401);
        assert_eq!(clients(&http), ["101", "67", "7", "1", "-"]);
        assert!(http.asked().last().unwrap().url.ends_with("/RotateCookies"));
        assert!(premium.cached_player().is_some());
    }
}

#[test]
fn only_a_recent_working_pair_skips_the_standard_player_after_reopening() {
    let (_, program) = script::program(TV_PLAYER).unwrap();
    let (web, tv) = (served("web", "4000000", false), served("tv", "4000000", true));
    let mut premium = Premium::from_cache(24680001, program.clone());
    premium.resume_pair(Duration::from_secs(3500));
    let http = Fake::answering(&[(200, &web), (200, &tv)]);
    let (stream, waits) = rounds(&mut premium, &fresh_session(), &http);
    assert_eq!(clients(&http), ["67", "7"]);
    assert_eq!(waits, 1);
    assert!(stream.start.is_some());
    assert!(premium.paired_for() <= Duration::from_secs(3500));
    for left in [Duration::ZERO, Duration::MAX] {
        let mut premium = Premium::from_cache(24680001, program.clone());
        premium.resume_pair(left);
        assert!(!premium.is_blocked());
    }
}

#[test]
fn a_marked_music_prefix_is_never_the_whole_song() {
    let (_, program) = script::program(TV_PLAYER).unwrap();
    for separator in [",", "%2C", "%2c"] {
        let web = served("web", "4000000", false).replace("dur=", &format!("fexp=15{separator}52227522&dur="));
        let http = Fake::answering(&[(200, BOT_CHECK), (200, &web), (200, NOT_PLAYED), NO_TV]);
        let mut premium = Premium::from_cache(24680001, program.clone());
        assert!(ready(premium.player(&lite(), &http, "v")).unwrap_err().bot_check());
        assert_eq!(clients(&http), ["101", "67", "7", "-"]);
    }
}

#[test]
fn an_expired_session_is_refreshed_once_for_both_players() {
    let (_, program) = script::program(TV_PLAYER).unwrap();
    let mut premium = Premium::from_cache(24680001, program);
    premium.resume_pair(BLOCKED);
    let response = |status, body: &str| crate::Response { status, body: body.as_bytes().to_vec(), ..Default::default() };
    let mut rotated = response(200, "");
    rotated.set_cookies.push("__Secure-1PSIDTS=ts2; Domain=.youtube.com; Secure".into());
    let http = Fake::with(vec![
        response(401, ""), response(401, ""), response(401, ""), rotated, response(200, &fixture("accounts_list")),
        response(200, &served("web", "4000000", false)), response(200, &served("tv", "4000000", true)),
    ]);
    let stream = ready(premium.player(&lite(), &http, "v")).unwrap();
    assert!(stream.start.is_some());
    assert_eq!(clients(&http), ["67", "7", "1", "-", "1", "67", "7"]);
    assert!(http.asked()[5..].iter().all(|r| r.header("Cookie").unwrap().contains("TS=ts2")));
}

#[test]
#[ignore = "set PLAYER_SCRIPTS to a directory of saved public player scripts"]
fn saved_players_prepare_and_reopen() {
    let folder = std::env::var_os("PLAYER_SCRIPTS").unwrap();
    let mut count = 0;
    for file in std::fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_none_or(|s| s != "js") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let player = Premium::prepare(&source).unwrap_or_else(|| panic!("could not prepare {}", path.display()));
        assert!(Script::load(&player.program).is_some(), "could not reopen {}", path.display());
        count += 1;
    }
    assert!(count > 0);
    eprintln!("reopened {count} saved players");
}
