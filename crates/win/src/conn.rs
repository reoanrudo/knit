use crate::audio;
use crate::dragdrop;
use crate::tray;
use crate::input::list_monitors;
use crate::registration_authenticated;
use crate::session::session;
use crate::state::{
    log_safe, now_ms, wall_ms, CONNECTED, MAIN_SHUTDOWN, METRIC_CONNECTS, METRIC_DROPS,
    METRIC_MAX_GAP_MS, METRIC_TOTAL_GAP_MS, RTT_MS, SPK_MUTE_MODE, WAKE, WTX,
};
use crate::xfer::{BULK_LINK, RX_BYTES, RX_DRAG};
use knit_common::proto::{compatible, decode, encode, safe_peer_name, Msg, VERSION};
use knit_common::secure;
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::process::exit;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// 最終接続時刻と断の検知時刻(単調時計の ms。「N分前」表示や断の長さの判定に使う。
/// 壁時計は NTP 補正で飛ぶため内部比較には使わない)、次の再試行時刻(0=待ちなし)
static LAST_CONNECTED_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DISCONNECTED_SINCE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static NEXT_RETRY_AT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 前回の周回で本体セッションまで進めた候補(次の並べ替えで先頭へ置く)。
/// LAN 発見は無認証の UDP 応答なので、応答順ではなく「認証できた実績」を優先する
static LAST_AUTHED: std::sync::Mutex<Option<IpAddr>> = std::sync::Mutex::new(None);
/// 認証に失敗した候補と、末尾へ回す期限(単調時計の ms)。プロセス内だけの記録で、
/// 期限が切れれば自然に候補へ戻る(除外はしない)
static FAILED_UNTIL: std::sync::Mutex<Vec<(IpAddr, u64)>> = std::sync::Mutex::new(Vec::new());
/// 1 周回で同時に繋ぎに行く候補の本数。却下されたときに次の候補を試せるだけ確保する
const CANDIDATES_PER_ROUND: usize = 4;

pub(crate) static CONNECTION_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 接続が確立した時の共通処理(時刻の記録と、長い断の後の再接続通知)
fn mark_connected() {
    CONNECTION_EPOCH.fetch_add(1, Ordering::AcqRel);
    CONNECTED.store(true, Ordering::Release);
    NEXT_RETRY_AT_MS.store(0, Ordering::Relaxed);
    let now = now_ms();
    let since = DISCONNECTED_SINCE_MS.swap(0, Ordering::Relaxed);
    LAST_CONNECTED_MS.store(now, Ordering::Relaxed);
    // 接続安定性の実測(scripts/stability-report.sh の集計源)。since=0 は断なしの接続。
    // 時刻は壁時計(プロセス再起動を跨ぐ集計のため)。gap の内部比較は単調時計
    let gap = if since == 0 { 0 } else { now.saturating_sub(since) };
    println!("[conn-metric] connected unix_ms={} gap_ms={gap}", wall_ms());
    // 稼働計測(診断の安定性表示の源)。断=再接続が成功した回数のみ数える
    if gap > 0 {
        METRIC_DROPS.fetch_add(1, Ordering::Relaxed);
        METRIC_TOTAL_GAP_MS.fetch_add(gap, Ordering::Relaxed);
        METRIC_MAX_GAP_MS.fetch_max(gap, Ordering::Relaxed);
    }
    METRIC_CONNECTS.fetch_add(1, Ordering::Relaxed);
}

/// 切断を記録する(次の再接続までの表示と、長い断の判定に使う)
fn note_disconnected() {
    CONNECTED.store(false, Ordering::Release);
    CONNECTION_EPOCH.fetch_add(1, Ordering::AcqRel);
    // ログの時刻は壁時計、以後の継続時間の計測は単調時計(DISCONNECTED_SINCE_MS)
    println!("[conn-metric] lost unix_ms={}", wall_ms());
    DISCONNECTED_SINCE_MS
        .compare_exchange(0, now_ms(), Ordering::Relaxed, Ordering::Relaxed)
        .ok();
}

/// 最終接続の表示(設定UI簡素化で表示場所を失ったが、診断・今後の状態行拡張の
/// ために残す)
#[allow(dead_code)]
pub fn last_connected_line() -> Option<String> {
    let ms = LAST_CONNECTED_MS.load(Ordering::Relaxed);
    if ms == 0 {
        return None;
    }
    let ago = now_ms().saturating_sub(ms) / 1000;
    let text = match ago {
        0..=4 => "たった今".to_string(),
        5..=59 => format!("{ago}秒前"),
        60..=3599 => format!("{}分前", ago / 60),
        _ => format!("{}時間前", ago / 3600),
    };
    Some(format!("最終接続 {text}"))
}

/// 次の再接続試行までの表示(接続待ちの見える化)。
/// 文言の組み立ては common::diagnose で Mac 側と共用
pub fn next_retry_line() -> Option<String> {
    knit_common::diagnose::next_retry_line(
        NEXT_RETRY_AT_MS.load(Ordering::Relaxed),
        CONNECTED.load(Ordering::Relaxed),
        now_ms(),
    )
}

/// 相手を見つけられない状態の継続表示(1 分を超えた断だけ出す)。
/// knit-win.log に「Mac を発見できず」の無限リトライが何時間も続いた
/// 実ログへの対処: 状態をログでしか確認できない問題をステータス窓の
/// 常時表示で解く。文言の組み立ては common::diagnose で Mac 側と共用
pub fn not_found_line() -> Option<String> {
    knit_common::diagnose::not_found_line(
        DISCONNECTED_SINCE_MS.load(Ordering::Relaxed),
        CONNECTED.load(Ordering::Relaxed),
        now_ms(),
    )
}

/// 接続モード(既定): 相手(Mac)へ接続し続ける。切断は指数バックオフで再接続
/// 本線がいま繋がっている Mac のアドレス(大容量経路・音声はここへ追従する)
pub(crate) static PEER: std::sync::Mutex<Option<std::net::IpAddr>> = std::sync::Mutex::new(None);
/// 接続相手の名前(hello で受け取る)。通知・ログへ出す
pub static PEER_NAME: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// 表示に使う相手の名前(実名)。hello を受け取る前・切断後は汎用の「端末」に
/// 落ちる(Mac 側の再接続通知・履歴ラベルと同じ規則。Mac 以外が相手でも成り立つ)
pub(crate) fn peer_display() -> String {
    let name = PEER_NAME
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .trim()
        .to_string();
    if name.is_empty() {
        "端末".into()
    } else {
        name
    }
}

/// LAN 昇格監視の世代(Tailscale 接続のたびに発行)。単一の常駐スレッド
///(lan_promotion_watch_loop)がこの世代を見て監視対象のセッションを切り替える
static LAN_WATCH: knit_common::net::LanPromotionWatch = knit_common::net::LanPromotionWatch::new();

/// Tailscale 接続中の LAN 昇格監視(単一の常駐スレッド・client_loop の最初に
/// 1 回だけ起こす)。起動一発目は LAN 発見が間に合わず Tailscale へ落ちる
/// ことがある(発見は 600ms で諦めるため)ため、Tailscale 接続の間は 30 秒毎に
/// LAN を探し直し、見つかれば本線を張り直して次の再接続で LAN 直へ昇格する。
/// 旧実装は Tailscale 接続のたびに監視スレッドを spawn して並走し、30 秒毎の
/// 探索ブロードキャストが重なっていた。判定(確立待ち・終了条件)は
/// knit_common::net::LanWatch の状態機械(単体テスト済み)へ委ねる
fn lan_promotion_watch_loop(port: u16, token: String) {
    let mut state = knit_common::net::LanWatch::new();
    let mut next_seek = Instant::now() + Duration::from_secs(30);
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let seek = state.step(
            LAN_WATCH.current(),
            CONNECTED.load(Ordering::Relaxed),
            LAST_CONNECTED_MS.load(Ordering::Relaxed),
            peer_ip(),
            Instant::now() >= next_seek,
            500,
        );
        if !seek {
            continue;
        }
        next_seek = Instant::now() + Duration::from_secs(30);
        if let Some(ip) = knit_common::discover::seek_first_lan(port, &token) {
            // 直近に失敗した(確定/一時的のどちらでも)相手へは張り替えない:
            // なりすましの応答者が同じ room を返すだけで、30 秒毎に本線を
            // 切らされる。一時的な失敗の記録は 2 分で自然に解ける
            if recently_failed(&failed_snapshot(), ip, now_ms()) {
                println!("[conn] LAN 直の発見({ip})は直近に接続で失敗した相手のため見送ります");
                continue;
            }
            println!("[conn] LAN 直の相手を発見({ip})。経路昇格のため張り替えます");
            if let Some(tx) = WTX.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                let _ = tx.send(MAIN_SHUTDOWN.to_string());
            }
        }
    }
}

/// 相手(Mac)に表示するこの端末の名前。登録(pairing)で名乗る COMPUTERNAME と
/// 同じ値を hello/hello_ok にも載せる(複数台接続の区別のため)。
/// KNIT_COMPUTERNAME が設定されていれば優先する(同名の PC を識別したいときの
/// 上書き口。hello の name と同じ safe_peer_name 規則で不正文字を除く)
pub(crate) fn device_name() -> String {
    let raw = std::env::var("KNIT_COMPUTERNAME")
        .ok()
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .or_else(|| {
            std::env::var("COMPUTERNAME")
                .ok()
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
        })
        .unwrap_or_else(|| "Windows".into());
    knit_common::proto::safe_peer_name(&raw)
}

pub(crate) fn peer_ip() -> Option<std::net::IpAddr> {
    *PEER.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------- 候補の並べ替えと却下の記録(S1) ----------
// LAN 発見は無認証の UDP 応答のため、同じ room を返す機器が 24900 で待つだけで
// 毎回先頭に選ばれ得る。認証できない候補は期限つきで末尾へ回し、同じ周回でも
// 次の候補を試す(正規の相手へ永久に繋がらない状態をなくす)

fn last_authed() -> Option<IpAddr> {
    *LAST_AUTHED.lock().unwrap_or_else(|e| e.into_inner())
}

/// 失敗記録の写し(並べ替えと LAN 昇格監視へ渡す。ロックを持ち出さない)
fn failed_snapshot() -> Vec<(IpAddr, u64)> {
    FAILED_UNTIL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 却下した候補を末尾へ回す時間。なりすましの応答者を毎周回の先頭で試し続け
/// ないための冷却。**確定した認証失敗**は長く、スリープ復帰直後の読み取り
/// タイムアウトのような**一時的な失敗**は短くする(正規の相手の一度の揺らぎで
/// LAN 側が 10 分間も候補の末尾／昇格見送りにならないように)
const AUTH_FAIL_COOLDOWN_MS: u64 = 10 * 60 * 1000;
const TRANSIENT_FAIL_COOLDOWN_MS: u64 = 2 * 60 * 1000;

/// 候補を却下した理由の区分。冷却時間が変わるため、ハンドシェイク段の失敗を
/// ここへ落としてから記録する
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RejectKind {
    /// 確定した認証失敗(相手の鍵が違う・hello_ok が不正/大きすぎる)
    Auth,
    /// 一時的な失敗(読み取りタイムアウト・EOF・切断・書き込み失敗など)
    Transient,
}

impl RejectKind {
    /// この候補を末尾へ回す時間(純関数)
    fn cooldown_ms(self) -> u64 {
        match self {
            RejectKind::Auth => AUTH_FAIL_COOLDOWN_MS,
            RejectKind::Transient => TRANSIENT_FAIL_COOLDOWN_MS,
        }
    }

    /// ログ用の区分名(IP とこの名前だけを出し、トークン等は載せない)
    fn label(self) -> &'static str {
        match self {
            RejectKind::Auth => "確定した認証失敗",
            RejectKind::Transient => "一時的な失敗",
        }
    }
}

/// ハンドシェイク段の I/O エラーを却下の区分へ落とす(純関数)。
/// `PermissionDenied` だけが「相手の鍵が違う」= 確定した認証失敗で、
/// タイムアウト・EOF・切断・その他は一時的な失敗として短く冷却する
fn classify_io_error(kind: std::io::ErrorKind) -> RejectKind {
    if kind == std::io::ErrorKind::PermissionDenied {
        RejectKind::Auth
    } else {
        RejectKind::Transient
    }
}

/// hello_ok の検査で見つかった不備
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HelloOkFault {
    /// 行が届く前に切れた(EOF)
    Eof,
    /// 行長の上限を超えた
    TooLarge,
    /// HelloOk として解釈できない
    Invalid,
}

/// hello_ok の不備を却下の区分へ落とす(純関数)。行が来る前の切断は一時的な
/// 失敗、内容が HelloOk でない・大きすぎるは確定した認証失敗(トークンが
/// 合っていても相手が別物)として長く冷却する
fn reject_for_hello_ok(fault: HelloOkFault) -> RejectKind {
    match fault {
        HelloOkFault::Eof => RejectKind::Transient,
        HelloOkFault::TooLarge | HelloOkFault::Invalid => RejectKind::Auth,
    }
}

/// ip が「期限が切れていない失敗記録」を持つか(純関数)
fn recently_failed(failed: &[(IpAddr, u64)], ip: IpAddr, now_ms: u64) -> bool {
    failed.iter().any(|(i, until)| *i == ip && now_ms < *until)
}

/// 失敗記録へ 1 件足す(純関数)。期限切れを落とし、同じ IP の記録は
/// 「残りの冷却が長い方」を残す(短い一時的失敗で長い冷却を縮めない)
fn record_failure(
    failed: &mut Vec<(IpAddr, u64)>,
    ip: IpAddr,
    now_ms: u64,
    kind: RejectKind,
) {
    failed.retain(|(_, until)| *until > now_ms);
    let until = now_ms + kind.cooldown_ms();
    match failed.iter_mut().find(|(i, _)| *i == ip) {
        Some(entry) => entry.1 = entry.1.max(until),
        None => failed.push((ip, until)),
    }
}

/// 却下した候補を期限つきで記憶する(次の周回の並べ替えで末尾へ回す)
fn note_rejected(ip: IpAddr, kind: RejectKind) {
    let mut failed = FAILED_UNTIL.lock().unwrap_or_else(|e| e.into_inner());
    record_failure(&mut failed, ip, now_ms(), kind);
}

/// 本体セッションまで進めた候補を記憶する(次の周回の先頭へ置く)
fn note_authenticated(ip: IpAddr) {
    *LAST_AUTHED.lock().unwrap_or_else(|e| e.into_inner()) = Some(ip);
    // 失敗記録が残っていると先頭へ置けなくなるため、成功した相手の記録は消す
    let now = now_ms();
    FAILED_UNTIL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(i, until)| *i != ip && *until > now);
}

/// 繋がった候補を候補の優先順位で並べ替える(純関数)。reachable_many は
/// 「繋がった順」で返すが、先に繋がった相手が正規の相手とは限らないため、
/// 順位は order_candidates が決めた候補の並びで決める。候補に無い相手は
/// 捨てずに末尾へ回す
fn prioritize_connected<C>(
    addrs: &[SocketAddr],
    connected: Vec<(C, SocketAddr)>,
) -> Vec<(C, SocketAddr)> {
    let rank = |a: &SocketAddr| {
        addrs
            .iter()
            .position(|x| x == a)
            .unwrap_or(usize::MAX)
    };
    let mut connected = connected;
    // sort_by_key は安定なので、同じ順位なら繋がった順のまま
    connected.sort_by_key(|(_, a)| rank(a));
    connected
}

/// 接続モード(既定): 候補(KNIT_HOST のカンマ区切り)へ同時に接続を試み、
/// 最初に繋がった経路を使う。切断は指数バックオフ+フルジッターで再接続し、
/// 電源イベント(WAKE)で待機を飛ばしてすぐ再試行する
pub(crate) fn client_loop(hosts: Option<String>, port: u16, token: &str, w: i32, h: i32) {
    // LAN 昇格監視(単一の常駐スレッド)。Tailscale 接続のたびに下で世代を発行
    // し、このスレッドが世代を見て監視対象のセッションを切り替える(旧実装は
    // 接続のたびに spawn して並走した)
    {
        let token = token.to_string();
        std::thread::spawn(move || lan_promotion_watch_loop(port, token));
    }
    let mut backoff = knit_common::retry::Backoff::new(
        Duration::from_millis(500),
        Duration::from_secs(10),
    );
    loop {
        let addrs = knit_common::connect::resolve(hosts.as_deref(), port, token);
        if addrs.is_empty() {
            // 候補が空ならダイヤルしない(スレッド 0 のまま 3.5 秒待つだけの
            // 無駄。発見 600ms と合算して再接続が遅れる)
            println!(
                "[conn] 接続先が見つかりません(LAN の相手を発見できず KNIT_HOST の候補も空です)"
            );
            let delay = backoff.next_delay();
            NEXT_RETRY_AT_MS.store(now_ms() + delay.as_millis() as u64, Ordering::Relaxed);
            WAKE.sleep(delay);
            continue;
        }
        // 前回認証できた相手を先頭、最近認証に失敗した相手を末尾へ回す。
        // 並びは「繋ぎに行く順」であり、繋がった順(速い順)とは別物として扱う
        let addrs = knit_common::connect::order_candidates(
            addrs,
            last_authed(),
            &failed_snapshot(),
            now_ms(),
        );
        let t0 = Instant::now();
        let connected = knit_common::connect::reachable_many(
            &addrs,
            Duration::from_secs(3),
            CANDIDATES_PER_ROUND,
        );
        if connected.is_empty() {
            println!("[conn] failed: どの接続先にも繋がりません");
        } else {
            // 繋がった順ではなく候補の優先順位で試す: 先に繋がった相手が
            // 正規の相手とは限らない(LAN 発見の応答は無認証)
            let mut rest: std::collections::VecDeque<_> =
                prioritize_connected(&addrs, connected).into();
            while let Some((stream, a)) = rest.pop_front() {
                println!("[conn] connected ({a}) in {}ms", t0.elapsed().as_millis());
                let attempt = client_attempt(stream, a, &mut rest, token, w, h);
                if attempt.try_next() {
                    // 認証まで進めなかった候補を記録し、同じ周回で次を試す。
                    // 冷却時間は却下の区分で決まる(確定した認証失敗だけ長い)。
                    // PEER / HOST_NOW / LAN 昇格監視は、実際にセッションを
                    // 始めた候補にだけ更新する(client_attempt 側)
                    if let Attempt::Rejected(kind) = &attempt {
                        note_rejected(a.ip(), *kind);
                    }
                    continue;
                }
                if let Attempt::Served(result) = attempt {
                    // バックオフのリセットはセッションが最後まで成功した時だけ
                    //(TCP だけ繋がる相手で高頻度の無限再試行にならないように)
                    match result {
                        Ok(()) => backoff.reset(),
                        Err(e) => println!("[disc] {e}"),
                    }
                    break;
                }
            }
        }
        let delay = backoff.next_delay();
        NEXT_RETRY_AT_MS.store(now_ms() + delay.as_millis() as u64, Ordering::Relaxed);
        WAKE.sleep(delay);
    }
}

/// 受信1行の上限(hello と本線で同じ値。巨大1行の無制限メモリ確保を防ぐ)
pub(crate) const MAX_LINE: u64 = 8 * 1024 * 1024;
/// 進行中のハンドシェイク数(黙る相手の接続で待ちが積み上がらないよう上限を設ける)
static HANDSHAKE_PENDING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// ハンドシェイク+hello 検証+hello_ok 送信までを1接続ぶんだけ行う。
/// accept ループは別スレッド+絶対期限(15秒)でこの関数を待つため、
/// 接続だけして黙る相手(slowloris・クラッシュループ)が待ち受けを塞がない
fn handshake_and_hello(
    stream: TcpStream,
    token: &str,
    w: i32,
    h: i32,
) -> Result<(std::io::BufReader<secure::Reader>, secure::Writer), String> {
    use std::io::{BufRead, Read};
    stream.set_nodelay(true).ok();
    stream.set_read_timeout(Some(Duration::from_secs(9))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
    let (r, mut wr) = secure::accept(stream, token, b"knit-main").map_err(|e| {
        format!("暗号化ハンドシェイク失敗: {e}(トークン不一致の可能性)")
    })?;
    let mut pre = std::io::BufReader::new(r);
    let mut line = String::new();
    match (&mut pre).take(MAX_LINE + 1).read_line(&mut line) {
        Ok(0) | Err(_) => return Err("closed before hello".into()),
        Ok(_) => {}
    }
    if line.len() as u64 > MAX_LINE {
        return Err("hello too large. dropped".into());
    }
    let ok = match decode(&line) {
        Some(Msg::Hello {
            ver,
            name,
            monitors,
            ..
        }) if compatible(ver) => {
            dragdrop::edge::PEER_VERSION.store(ver, Ordering::Relaxed);
            // 表示名は制御文字・Bidi オーバーライドを除去してから載せる
            *PEER_NAME.lock().unwrap_or_else(|e| e.into_inner()) = {
                let n = safe_peer_name(name.trim());
                if n.is_empty() {
                    "端末".into()
                } else {
                    n
                }
            };
            println!(
                "[hello] from {} モニター: {}",
                log_safe(&name),
                knit_common::proto::Monitor::summary(&monitors)
            );
            true
        }
        _ => false,
    };
    if !ok {
        return Err("invalid hello".into());
    }
    // hello_ok(相手=Mac が画面サイズを得られるよう自画面 w/h と全モニターを含れる)。
    // name には登録時と同じ端末名(COMPUTERNAME)を名乗る: 複数台を Mac に繋いだ
    // ときにピア選択・通知で区別できるようにする(固定文字列だと全台同名になる)
    if wr
        .write_all(
            encode(&Msg::HelloOk {
                name: device_name(),
                w,
                h,
                ver: VERSION,
                id: knit_common::proto::device_id(),
                monitors: list_monitors(),
            })
            .as_bytes(),
        )
        .and_then(|_| wr.flush())
        .is_err()
    {
        return Err("hello_ok 送信に失敗しました".into());
    }
    Ok((pre, wr))
}

/// 待受モード(KNIT_ROLE=server): 相手(Mac=クライアント)からの接続を受け入れる。
/// hello のトークン検証後に hello_ok(自画面 w/h 付き)を返す
pub(crate) fn server_loop(token: &str, port: u16, w: i32, h: i32) {
    let bind_ip = knit_common::envutil::get("KNIT_BIND").unwrap_or_else(|| "0.0.0.0".to_string());
    let listener = match std::net::TcpListener::bind((bind_ip.as_str(), port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[fatal] listen {bind_ip}:{port} failed: {e}");
            // ポート占有での起動失敗をトレイのバルーンへも出す(exit するとログしか
            // 残らないため)。tray::start は main の中で先に走っているため通知窓はある
            tray::notify(
                "Knitを起動できません",
                &format!(
                    "ポート {port} が他のアプリに使用中です。他のKnit(旧 Tsunagu 等)が動いていないか確認してください"
                ),
            );
            exit(1);
        }
    };
    println!("[info] listening on {bind_ip}:{port}");
    // 認証に失敗し続ける接続の連打を鈍らせる(正規の接続が成功すれば即回復)
    let mut throttle = secure::FailThrottle::new();
    loop {
        let (stream, peer) = match listener.accept() {
            Ok(x) => {
                knit_common::net::tune_tcp(&x.0);
                x
            }
            Err(e) => {
                println!("[conn] accept error: {e}");
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        println!("[conn] accepted from {peer}");
        // 接続元の制限(既定は LAN・有線直結のみ。Tailscale は KNIT_ALLOW_TS=1、
        // インターネット側は KNIT_ALLOW_ANY=1 で許可)。認証は暗号化ハンドシェイクで行う
        if !knit_common::net::is_allowed(peer.ip()) {
            println!(
                "[conn] rejected: {peer} は許可範囲外です(Tailscale は KNIT_ALLOW_TS=1、他ネットワークは KNIT_ALLOW_ANY=1 で許可)"
            );
            std::thread::sleep(throttle.fail());
            continue;
        }
        // ハンドシェイク+hello に絶対期限を切る(接続だけして黙る相手が待ち受けを塞ぐと、
        // 正規の再接続まで受け付けられなくなるため)。同時に待つハンドシェイクも少量に絞る
        if HANDSHAKE_PENDING.load(Ordering::Relaxed) >= 4 {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        HANDSHAKE_PENDING.fetch_add(1, Ordering::Relaxed);
        let (hs_tx, hs_rx) = std::sync::mpsc::channel();
        {
            let token = token.to_string();
            std::thread::spawn(move || {
                let out = handshake_and_hello(stream, &token, w, h);
                HANDSHAKE_PENDING.fetch_sub(1, Ordering::Relaxed);
                let _ = hs_tx.send(out);
            });
        }
        let (pre, wr) = match hs_rx.recv_timeout(Duration::from_secs(15)) {
            Ok(Ok(x)) => x,
            Ok(Err(e)) => {
                println!("[conn] {e}");
                std::thread::sleep(throttle.fail());
                continue;
            }
            Err(_) => {
                println!("[conn] ハンドシェイクが15秒で完了しないため切断({peer})");
                std::thread::sleep(throttle.fail());
                continue;
            }
        };
        *PEER.lock().unwrap_or_else(|e| e.into_inner()) = Some(peer.ip());
        mark_connected();
        throttle.success();
        registration_authenticated(token);
        println!("[conn] established");
        audio::speaker_connect_mute(SPK_MUTE_MODE.load(Ordering::Relaxed));
        if let Err(e) = session(pre, wr) {
            println!("[disc] {e}");
        }
        note_disconnected();
        // 切断で進行中の掴み越境ドラッグを残さない(以降はタイマー保険も引き継ぐ)
        dragdrop::relay_cancel();
        dragdrop::edge::reset();
        // 相手の版も戻す: 未接続=版 0 にしないと、切断中の送信判定が前回接続の
        // 版のままで実態と乖離する(Mac 側 on_disconnect と同じ不変条件)
        dragdrop::edge::PEER_VERSION.store(0, Ordering::Relaxed);
        RTT_MS.store(0, Ordering::Relaxed);
        *WTX.lock().unwrap_or_else(|e| e.into_inner()) = None;
        BULK_LINK.clear();
        // サーバー側の切断でも受信表示を解く(run_client_session と同一の後始末)
        *RX_DRAG.lock().unwrap_or_else(|e| e.into_inner()) = None;
        RX_BYTES.store(0, Ordering::Relaxed);
        speaker_disconnect_if_audio_down();
        println!("[conn] lost. waiting for reconnect...");
    }
}

/// 候補 1 本の試行結果。ハンドシェイク段の失敗(却下)と本体セッションの
/// 終了を型で区別する: 却下は同じ周回で次の候補へ、セッション終了は周回の終わり
enum Attempt {
    /// ハンドシェイク段で落ちた候補。冷却時間が変わるため理由の区分を持つ
    Rejected(RejectKind),
    /// 本体セッションまで進んで終了した(戻り値はセッションの終わり方)
    Served(std::io::Result<()>),
}

impl Attempt {
    /// 同じ周回で次の候補を試すか(却下のときだけ true)。
    /// 本体セッションまで進んだ候補は、終わり方がどうであれこの周回の相手
    fn try_next(&self) -> bool {
        matches!(self, Attempt::Rejected(_))
    }
}

/// 1 候補を試す。ハンドシェイク+hello_ok の段で落ちたら候補を却下して戻り、
/// 通れば本体セッションを終了まで見届ける。セッションが始まった時点で、
/// まだ試していない候補の接続(`rest`)は閉じる(相手側に待ちを残さない)
fn client_attempt(
    stream: TcpStream,
    addr: SocketAddr,
    rest: &mut std::collections::VecDeque<(TcpStream, SocketAddr)>,
    token: &str,
    w: i32,
    h: i32,
) -> Attempt {
    let (pre, writer) = match client_handshake(stream, token, w, h) {
        Ok(x) => x,
        Err((kind, why)) => {
            println!(
                "[conn] {addr} を却下({}): {why}。次の候補を試します",
                kind.label()
            );
            return Attempt::Rejected(kind);
        }
    };
    rest.clear();
    Attempt::Served(run_client_session(pre, writer, token, addr))
}

/// ハンドシェイク+hello_ok まで(この段の失敗は「候補の却下」として扱う)。
/// 失敗は `RejectKind` で「確定した認証失敗」と「一時的な失敗」に分け、
/// 呼び出し側が冷却時間を変えられるようにする
fn client_handshake(
    stream: TcpStream,
    token: &str,
    w: i32,
    h: i32,
) -> Result<(BufReader<secure::Reader>, secure::Writer), (RejectKind, String)> {
    stream.set_nodelay(true).ok();
    stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
    // 暗号化ハンドシェイクと hello_ok 待ちに期限を切る(Mac が accept 後に応答しない場合に
    // 再接続ループへ戻れるように)。本体の受信タイムアウトは session で設定し直す
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let (r, mut writer) = secure::connect(stream, token, b"knit-main").map_err(|e| {
        (
            classify_io_error(e.kind()),
            format!("暗号化ハンドシェイク失敗: {e}(トークン不一致の可能性)"),
        )
    })?;
    let hello = encode(&Msg::Hello {
        ver: VERSION,
        name: device_name(),
        token: String::new(),
        w,
        h,
        id: knit_common::proto::device_id(),
        monitors: list_monitors(),
    });
    writer
        .write_all(hello.as_bytes())
        .and_then(|_| writer.flush())
        .map_err(|e| (classify_io_error(e.kind()), format!("hello を送れません: {e}")))?;
    // hello_ok と後続(Cfg 等)を同じ受信器で読む。旧実装は hello_ok 用と本体用で
    // BufReader を別々に作り、直後に届いた Cfg を前者のバッファに取り残して失っていた。
    // 読み取りは待受側(handshake_and_hello)と同じ行長上限付きにする
    let mut pre = BufReader::new(r);
    let mut line = String::new();
    let read = {
        use std::io::Read;
        (&mut pre)
            .take(MAX_LINE + 1)
            .read_line(&mut line)
            .map_err(|e| {
                (
                    classify_io_error(e.kind()),
                    format!("hello_ok を受け取れません: {e}"),
                )
            })?
    };
    // 0 バイト=行が届く前の切断。鍵は合っていたので一時的な失敗として扱う
    if read == 0 {
        return Err((
            reject_for_hello_ok(HelloOkFault::Eof),
            "hello_ok の前に切断されました".into(),
        ));
    }
    if line.len() as u64 > MAX_LINE {
        return Err((
            reject_for_hello_ok(HelloOkFault::TooLarge),
            "hello_ok too large".into(),
        ));
    }
    match decode(line.trim()) {
        Some(Msg::HelloOk {
            name,
            w: mw,
            h: mh,
            ver,
            monitors,
            ..
        }) => {
            dragdrop::edge::PEER_VERSION.store(ver, Ordering::Relaxed);
            *PEER_NAME.lock().unwrap_or_else(|e| e.into_inner()) = {
                let n = safe_peer_name(name.trim());
                if n.is_empty() {
                    "端末".into()
                } else {
                    n
                }
            };
            println!(
                "[hello] ok from {} (mac screen {mw}x{mh}) モニター: {}",
                log_safe(&name),
                knit_common::proto::Monitor::summary(&monitors)
            );
        }
        _ => {
            return Err((
                reject_for_hello_ok(HelloOkFault::Invalid),
                "invalid hello_ok".into(),
            ))
        }
    }
    Ok((pre, writer))
}

/// 本体セッション: セッションを始めた候補の記録(経路・相手・LAN 昇格監視)を
/// 更新してから本体へ入り、切断の後始末まで行う。PEER / HOST_NOW / LAN 昇格監視を
/// 更新するのは、実際にここへ到達した候補(認証できた相手)だけ
fn run_client_session(
    pre: BufReader<secure::Reader>,
    writer: secure::Writer,
    token: &str,
    addr: SocketAddr,
) -> std::io::Result<()> {
    *PEER.lock().unwrap_or_else(|e| e.into_inner()) = Some(addr.ip());
    *crate::tray::HOST_NOW
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = addr.ip().to_string();
    // 起動一発目は LAN 発見が間に合わず Tailscale へ落ちることがある
    //(発見は 600ms で諦めるため)。Tailscale 接続の間は 30 秒毎に LAN を
    // 探し直し、見つかれば本線を張り直して次の再接続で LAN 直へ昇格する
    if knit_common::net::is_tailscale(addr.ip()) {
        // 監視は lan_promotion_watch_loop(単一の常駐スレッド)が担い、
        // ここでは世代の発行だけ行う。旧実装は接続のたびにスレッドを
        // spawn するため、Tailscale 経路の再接続を重ねるほど監視が
        // 並走した(世代が変わると古い監視は自然終了する)
        LAN_WATCH.begin();
    }
    note_authenticated(addr.ip());
    mark_connected();
    registration_authenticated(token);
    audio::speaker_connect_mute(SPK_MUTE_MODE.load(Ordering::Relaxed));
    let r = session(pre, writer);
    note_disconnected();
    // 切断で進行中の掴み越境ドラッグを残さない(以降はタイマー保険も引き継ぐ)
    dragdrop::relay_cancel();
    dragdrop::edge::reset();
    // 相手の版も戻す(未接続=版 0。Mac 側 on_disconnect と同じ不変条件)
    dragdrop::edge::PEER_VERSION.store(0, Ordering::Relaxed);
    // 進行中表示も止める(送信はエラーで、受信は切断でそれぞれ終わる)
    *RX_DRAG.lock().unwrap_or_else(|e| e.into_inner()) = None;
    RX_BYTES.store(0, Ordering::Relaxed);
    // 旧セッションの RTT が再接続直後に「前の接続の値」として表示されるのを防ぐ
    RTT_MS.store(0, Ordering::Relaxed);
    // 旧セッションの送信チャネルを外す(切断中にトレイ等が旧ソケットへ書き込むのを防ぐ)
    *WTX.lock().unwrap_or_else(|e| e.into_inner()) = None;
    BULK_LINK.clear();
    speaker_disconnect_if_audio_down();
    r
}

/// 本線切断時のスピーカーミュート解除。音声ストリーム(独立スレッド・無限再接続)
/// がまだ確立している間は解除しない: 本線だけの瞬断でここを解除すると、
/// Mac から鳴っている音と Windows スピーカーの音が二重に発音する。
/// 音声線も切れていれば(Mac 側の終了・ネットワーク断)通常どおり復元する。
/// ミュートを維持したままでも、音声線が死んだ後の本線再接続で改めて
/// 適用し直されるため、復元機会は失われない(spkstate の退避記録にも残る)
fn speaker_disconnect_if_audio_down() {
    if audio::AUDIO_LINK_UP.load(Ordering::Relaxed) {
        println!("[spk] 本線切断。音声ストリームが生存のためミュートを維持します");
    } else {
        audio::speaker_disconnect();
    }
}

#[cfg(test)]
mod peer_display_tests {
    use super::{peer_display, PEER_NAME};

    fn set_name(name: &str) {
        *PEER_NAME.lock().unwrap_or_else(|e| e.into_inner()) = name.to_string();
    }

    fn name_now() -> String {
        PEER_NAME
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// テスト前の相手名へ必ず戻す(後続テストへ状態を漏らさない)
    struct Restore(String);
    impl Drop for Restore {
        fn drop(&mut self) {
            set_name(&self.0);
        }
    }

    /// 名前が未受信・空白だけなら汎用の「端末」へ落とし、前後の空白は落とす。
    /// 通知や再接続メッセージに空の名前を出さないための境界
    #[test]
    fn blank_names_fall_back_to_the_generic_label() {
        let _restore = Restore(name_now());
        set_name("");
        assert_eq!(peer_display(), "端末");
        set_name("   \n");
        assert_eq!(peer_display(), "端末");
        set_name("  MacBook Pro  ");
        assert_eq!(peer_display(), "MacBook Pro");
        // 実名が「端末」でもそのまま(空欄ではないので汎用名へ落とさない)
        set_name("端末");
        assert_eq!(peer_display(), "端末");
    }
}

#[cfg(test)]
mod candidate_round_tests {
    use super::{
        classify_io_error, prioritize_connected, recently_failed, record_failure,
        reject_for_hello_ok, Attempt, HelloOkFault, RejectKind, AUTH_FAIL_COOLDOWN_MS,
        TRANSIENT_FAIL_COOLDOWN_MS,
    };
    use std::io::ErrorKind;
    use std::net::{IpAddr, SocketAddr};

    fn sa(last: u8) -> SocketAddr {
        SocketAddr::from(([10, 0, 0, last], 24900))
    }

    /// 繋がった順ではなく候補の優先順位で試す: LAN 発見の応答は無認証のため、
    /// 速く繋がった相手(なりすまし)が正規の相手とは限らない
    #[test]
    fn connected_candidates_are_ordered_by_candidate_priority() {
        let addrs = vec![sa(1), sa(2), sa(3)];
        // 繋がった順は 3 → 1 → 2 でも、試す順は候補の並び(1 → 2 → 3)
        let connected = vec![("third", sa(3)), ("first", sa(1)), ("second", sa(2))];
        assert_eq!(
            prioritize_connected(&addrs, connected),
            vec![("first", sa(1)), ("second", sa(2)), ("third", sa(3))]
        );
        // 候補に無い相手は捨てずに末尾へ回す
        let extra = SocketAddr::from(([10, 0, 0, 9], 24900));
        assert_eq!(
            prioritize_connected(&[sa(1)], vec![("extra", extra), ("one", sa(1))]),
            vec![("one", sa(1)), ("extra", extra)]
        );
    }

    /// 却下(ハンドシェイク段の失敗)だけ次の候補へ進む。セッションまで
    /// 進んだ候補は、終わり方がどうであれこの周回の相手として確定する
    #[test]
    fn only_a_rejected_candidate_falls_through_to_the_next_one() {
        assert!(Attempt::Rejected(RejectKind::Auth).try_next());
        assert!(Attempt::Rejected(RejectKind::Transient).try_next());
        assert!(!Attempt::Served(Ok(())).try_next());
        assert!(!Attempt::Served(Err(std::io::Error::other("lost"))).try_next());
    }

    /// ハンドシェイク段の失敗の分類と冷却時間: 相手の鍵が違う
    /// (PermissionDenied)は確定した認証失敗として 10 分、スリープ復帰直後の
    /// 読み取りタイムアウト・EOF・切断などは一時的な失敗として 2 分。
    /// hello_ok が不正・大きすぎるは確定、行が届く前の切断は一時的
    #[test]
    fn handshake_failures_are_classified_into_definite_or_transient() {
        assert_eq!(classify_io_error(ErrorKind::PermissionDenied), RejectKind::Auth);
        for kind in [
            ErrorKind::TimedOut,
            ErrorKind::UnexpectedEof,
            ErrorKind::ConnectionReset,
            ErrorKind::ConnectionAborted,
            ErrorKind::BrokenPipe,
            ErrorKind::WouldBlock,
            ErrorKind::WriteZero,
            ErrorKind::Other,
        ] {
            assert_eq!(
                classify_io_error(kind),
                RejectKind::Transient,
                "一時的な失敗として扱う: {kind:?}"
            );
        }
        // hello_ok の不備(行が来る前の切断だけが一時的)
        assert_eq!(reject_for_hello_ok(HelloOkFault::Eof), RejectKind::Transient);
        assert_eq!(reject_for_hello_ok(HelloOkFault::TooLarge), RejectKind::Auth);
        assert_eq!(reject_for_hello_ok(HelloOkFault::Invalid), RejectKind::Auth);
        // 冷却時間の対応(確定=10 分 / 一時的=2 分)
        assert_eq!(RejectKind::Auth.cooldown_ms(), AUTH_FAIL_COOLDOWN_MS);
        assert_eq!(RejectKind::Transient.cooldown_ms(), TRANSIENT_FAIL_COOLDOWN_MS);
        assert_eq!(AUTH_FAIL_COOLDOWN_MS, 10 * 60 * 1000);
        assert_eq!(TRANSIENT_FAIL_COOLDOWN_MS, 2 * 60 * 1000);
        assert!(TRANSIENT_FAIL_COOLDOWN_MS < AUTH_FAIL_COOLDOWN_MS);
    }

    /// 失敗の記録は期限つき: 期限内だけ「最近失敗した相手」とみなし、
    /// 期限が切れれば元の候補へ戻る(除外はしない)。一時的な失敗は 2 分で
    /// 解け、確定した認証失敗(10 分)を短い方で縮めない
    #[test]
    fn a_rejected_peer_is_deferred_only_until_the_cooldown_expires() {
        let ip = IpAddr::from([10, 0, 0, 2]);
        let mut failed = Vec::new();
        // 確定した認証失敗 → 10 分
        record_failure(&mut failed, ip, 1_000, RejectKind::Auth);
        assert!(recently_failed(&failed, ip, 1_000));
        assert!(recently_failed(&failed, ip, 1_000 + AUTH_FAIL_COOLDOWN_MS - 1));
        assert!(!recently_failed(&failed, ip, 1_000 + AUTH_FAIL_COOLDOWN_MS));
        // 別の IP は巻き込まない
        assert!(!recently_failed(&failed, IpAddr::from([10, 0, 0, 3]), 1_000));
        // 一時的な失敗(2 分)は長い冷却を縮めない(残りの長い方を残す)
        record_failure(&mut failed, ip, 2_000, RejectKind::Transient);
        assert_eq!(failed, vec![(ip, 1_000 + AUTH_FAIL_COOLDOWN_MS)]);
        // 一時的な失敗だけなら 2 分で解ける
        let mut transient = Vec::new();
        record_failure(&mut transient, ip, 0, RejectKind::Transient);
        assert!(recently_failed(&transient, ip, TRANSIENT_FAIL_COOLDOWN_MS - 1));
        assert!(!recently_failed(&transient, ip, TRANSIENT_FAIL_COOLDOWN_MS));
        // 期限切れの記録は捨てる
        let other = IpAddr::from([10, 0, 0, 4]);
        record_failure(
            &mut failed,
            other,
            1_000 + AUTH_FAIL_COOLDOWN_MS,
            RejectKind::Transient,
        );
        assert_eq!(
            failed,
            vec![(other, 1_000 + AUTH_FAIL_COOLDOWN_MS + TRANSIENT_FAIL_COOLDOWN_MS)]
        );
    }
}
