//! Explicit, short-lived enrollment. Discovery is only a hint; SPAKE2 and Noise
//! authenticate the code before any persistent credential is transferred.
use crate::credentials;
use blake2::{Blake2s256, Digest};
use curve25519_dalek::{constants::X25519_BASEPOINT, MontgomeryPoint};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::{
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

pub const PORT: u16 = 24904;
pub const LIFETIME: Duration = Duration::from_secs(300);
const MAX_ATTEMPTS: usize = 3;
const IO_TIMEOUT: Duration = Duration::from_secs(8);
const ASK: &[u8] = b"KNIT-PAIR-DISCOVER-1";
const LABEL: &[u8] = b"knit-enrollment-v1";
/// 承認方式(6桁を打たずに、両方の画面の確認番号を見比べて許可する)の開始を示す印
const SAS_MARK: &[u8] = b"KNIT-SAS1";
/// 承認方式で、人が確認番号を見比べて押すまで待つ時間(登録の期限を超えない)
const APPROVAL_WINDOW: Duration = Duration::from_secs(120);
/// 持ち主へ「許可しますか」を尋ねる関数(名前・確認番号・相手のアドレス・相手がまだいるかの確認)
type AskFn = dyn Fn(String, String, SocketAddr, &dyn Fn() -> bool) -> io::Result<bool>;

/// 登録処理でエラーが起きた段階。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Connect,
    Invitation,
    Exchange,
    Approval,
    Save,
}

#[derive(Debug)]
struct PairError {
    stage: Stage,
    source: io::Error,
}
impl std::fmt::Display for PairError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.source.fmt(f)
    }
}
impl std::error::Error for PairError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}
fn with_stage(stage: Stage, error: io::Error) -> io::Error {
    if stage_of(&error).is_some() {
        return error;
    }
    io::Error::new(
        error.kind(),
        PairError {
            stage,
            source: error,
        },
    )
}
pub fn stage_of(error: &io::Error) -> Option<Stage> {
    error
        .get_ref()?
        .downcast_ref::<PairError>()
        .map(|e| e.stage)
}
pub fn pairing_hint(stage: Option<Stage>, kind: io::ErrorKind) -> &'static str {
    match stage {
        Some(Stage::Connect) => "相手の端末から応答がありません。相手で Knit が起動しているか、IP アドレス、同じネットワークにいるかを確認してください。",
        Some(Stage::Invitation) => "相手の端末で登録画面が開かれていません。相手の設定「接続」から「端末を登録…」を開いてください。",
        Some(Stage::Exchange) => "コードが違うか、期限が切れています。相手の画面に出ている新しいコードでやり直してください。",
        Some(Stage::Approval) if kind == io::ErrorKind::PermissionDenied => "相手の端末で拒否されました。",
        Some(Stage::Approval) => "相手の端末で「許可」が押されませんでした。相手の画面を確認して、もう一度やり直してください。",
        Some(Stage::Save) => "登録情報を保存できませんでした。Windowsのユーザーと保存先を確認してください。",
        None if matches!(kind, io::ErrorKind::ConnectionRefused | io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => "相手の端末に接続できません。登録画面・ネットワーク・IPを確認してください。",
        None if kind == io::ErrorKind::PermissionDenied => "相手の端末で許可されませんでした。もう一度やり直してください。",
        None => "登録できませんでした。相手の画面を確認し、期限切れなら新しく開いてやり直してください。",
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Candidate {
    pub name: String,
    pub address: SocketAddr,
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Beacon {
    version: u8,
    name: String,
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Credential {
    token: String,
    port: u16,
}

/// 相手から「つなぎたい」と求められた。確認番号が相手の画面と同じなら `approve`、心当たりがなければ `deny`。
/// 一定時間応答が無ければ拒否として扱う。
pub struct Approval {
    pub name: String,
    /// 両方の画面に出る4桁の確認番号
    pub sas: String,
    pub peer: SocketAddr,
    decision: mpsc::Sender<bool>,
}
impl Approval {
    pub fn approve(&self) {
        let _ = self.decision.send(true);
    }
    pub fn deny(&self) {
        let _ = self.decision.send(false);
    }
}
impl std::fmt::Debug for Approval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 確認番号はログに出さない
        write!(f, "Approval({} from {})", self.name, self.peer)
    }
}
impl PartialEq for Approval {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.sas == other.sas && self.peer == other.peer
    }
}

#[derive(Debug, PartialEq)]
pub enum Event {
    Approval(Approval),
    /// 確認待ちの間に、依頼した側が接続を切った(確認画面を取り下げる)
    Withdrawn,
    AttemptFailed(usize),
    Registered(SocketAddr),
    Expired,
    Locked,
}

pub fn parse_code(input: &str) -> io::Result<String> {
    // Separators are permitted for the displayed form "123 456", never other characters.
    let code: String = input
        .trim()
        .chars()
        .filter(|c| *c != ' ' && *c != '-')
        .collect();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "相手の画面に表示された6桁の数字を入力してください。",
        ));
    }
    Ok(code)
}
fn new_code() -> io::Result<String> {
    loop {
        let entropy = credentials::generate()?;
        let n = u32::from_str_radix(&entropy[..8], 16).map_err(invalid)?;
        if n < 4_294_000_000 {
            return Ok(format!("{:06}", n % 1_000_000));
        }
    }
}
fn invalid(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}
#[cfg(test)]
fn frame_read(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len = [0; 2];
    r.read_exact(&mut len)?;
    let len = u16::from_be_bytes(len) as usize;
    if len == 0 || len > 1024 {
        return Err(invalid("invalid enrollment frame length"));
    }
    let mut bytes = vec![0; len];
    r.read_exact(&mut bytes)?;
    Ok(bytes)
}
#[cfg(test)]
fn configure(s: &TcpStream, timeout: Duration) -> io::Result<()> {
    s.set_nonblocking(false)?;
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(timeout))
}
/// 招待・承認の残り時間。期限は壁時計(絶対時刻)で持つため、スリープ中も
/// (単調時計は止まるが壁は進むため)期限は延命されない。戻り値 0=失効
pub fn remaining(until: SystemTime, now: SystemTime) -> Duration {
    until.duration_since(now).unwrap_or_default()
}

fn check_active(stop: &AtomicBool, until: SystemTime) -> io::Result<()> {
    if stop.load(Ordering::SeqCst) || remaining(until, SystemTime::now()).is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "invitation closed",
        ));
    }
    Ok(())
}

/// Dropping the invitation immediately cancels its sockets and joins its workers.
/// The code is intentionally not Debug/Serialize and never included in discovery.
pub struct Invitation {
    pub code: String,
    pub events: mpsc::Receiver<Event>,
    stop: Arc<AtomicBool>,
    active: Arc<Mutex<Option<TcpStream>>>,
    workers: Vec<JoinHandle<()>>,
}
impl Invitation {
    pub fn open(
        registry: std::sync::Arc<crate::registry::DeviceRegistry>,
        service_port: u16,
    ) -> io::Result<Self> {
        Self::bind(
            "0.0.0.0:24904".parse().unwrap(),
            registry,
            service_port,
            LIFETIME,
        )
    }
    fn bind(
        address: SocketAddr,
        registry: std::sync::Arc<crate::registry::DeviceRegistry>,
        service_port: u16,
        lifetime: Duration,
    ) -> io::Result<Self> {
        if service_port == 0 {
            return Err(invalid("invalid credential"));
        }
        let tcp = TcpListener::bind(address)?;
        let udp = UdpSocket::bind(tcp.local_addr()?)?;
        tcp.set_nonblocking(true)?;
        udp.set_read_timeout(Some(Duration::from_millis(100)))?;
        let code = new_code()?;
        let invitation_id = credentials::generate()?;
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(Mutex::new(None));
        // 登録コードの有効期限は壁時計の絶対時刻で持つ。単調時計(Instant)は
        // スリープ中に止まるため、眠っている間に招待が延命されてしまう
        let until = SystemTime::now() + lifetime;
        let (tx, events) = mpsc::channel();
        // ビーコンは LAN 上の全員から見える。端末名(人名・社名を含むことがある)を
        // 載せず、固定の匿名ラベルで応答する。登録の突合は4桁の確認番号と
        // 送信元アドレスで行うため、名前は登録に必要ない
        let name = beacon_name();
        let beacon = serde_json::to_vec(&Beacon {
            version: 1,
            name: safe_name(&name),
        })
        .map_err(invalid)?;
        let discovery_stop = stop.clone();
        let discovery = thread::spawn(move || {
            let mut data = [0; 128];
            let mut last = Instant::now() - Duration::from_secs(1);
            while !discovery_stop.load(Ordering::SeqCst)
                && !remaining(until, SystemTime::now()).is_zero()
            {
                if let Ok((n, from)) = udp.recv_from(&mut data) {
                    if &data[..n] == ASK
                        && crate::net::is_allowed(from.ip())
                        && last.elapsed() >= Duration::from_millis(30)
                    {
                        let _ = udp.send_to(&beacon, from);
                        last = Instant::now();
                    }
                }
            }
        });
        let worker_stop = stop.clone();
        let worker_active = active.clone();
        let worker_code = code.clone();
        let server_name = safe_name(&name);
        let worker = thread::spawn(move || {
            let registry = &registry;
            let mut attempts = 0;
            while check_active(&worker_stop, until).is_ok() {
                match tcp.accept() {
                    Ok((s, peer)) if crate::net::is_allowed(peer.ip()) => {
                        attempts += 1;
                        let timeout = remaining(until, SystemTime::now()).min(IO_TIMEOUT);
                        if timeout.is_zero() {
                            break;
                        }
                        let attempt_until = Instant::now() + timeout;
                        *worker_active.lock().unwrap_or_else(|e| e.into_inner()) =
                            s.try_clone().ok();
                        // 承認方式: 画面の持ち主に「許可しますか」を尋ね、答えを待つ
                        let ask_tx = tx.clone();
                        let ask_stop = worker_stop.clone();
                        let ask = move |name: String,
                                        sas: String,
                                        from: SocketAddr,
                                        alive: &dyn Fn() -> bool|
                              -> io::Result<bool> {
                            let (decision, answer) = mpsc::channel();
                            ask_tx
                                .send(Event::Approval(Approval {
                                    name,
                                    sas,
                                    peer: from,
                                    decision,
                                }))
                                .map_err(|_| invalid("no approver"))?;
                            let wait_until = SystemTime::now() + APPROVAL_WINDOW;
                            while !remaining(wait_until, SystemTime::now()).is_zero()
                                && !ask_stop.load(Ordering::SeqCst)
                            {
                                match answer.recv_timeout(Duration::from_millis(100)) {
                                    Ok(v) => return Ok(v),
                                    Err(mpsc::RecvTimeoutError::Timeout) => {
                                        // 依頼した側が去ったら、確認画面を取り下げて占有を解く
                                        if !alive() {
                                            let _ = ask_tx.send(Event::Withdrawn);
                                            return Ok(false);
                                        }
                                    }
                                    Err(_) => return Ok(false),
                                }
                            }
                            Ok(false)
                        };
                        let result = serve_one(
                            s,
                            peer,
                            &worker_code,
                            &invitation_id,
                            registry,
                            service_port,
                            &worker_stop,
                            attempt_until,
                            until,
                            &server_name,
                            &ask,
                        );
                        worker_active
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take();
                        if result.is_ok() {
                            let _ = tx.send(Event::Registered(peer));
                            break;
                        }
                        if worker_stop.load(Ordering::SeqCst) {
                            break;
                        }
                        // 何も送らずに去った接続(候補確認の probe・ポート走査)は
                        // 試行に数えない: コードを一度も試していなければ総当たり
                        // の危険が増えないため、試行制限の意味は保たれる
                        if matches!(&result, Err(e) if e.kind() == io::ErrorKind::ConnectionAborted)
                        {
                            attempts -= 1;
                            continue;
                        }
                        if attempts >= MAX_ATTEMPTS {
                            let _ = tx.send(Event::Locked);
                            break;
                        }
                        let _ = tx.send(Event::AttemptFailed(MAX_ATTEMPTS - attempts));
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(40))
                    }
                    Err(_) => break,
                }
            }
            if remaining(until, SystemTime::now()).is_zero() {
                let _ = tx.send(Event::Expired);
            }
            worker_stop.store(true, Ordering::SeqCst);
        });
        Ok(Self {
            code,
            events,
            stop,
            active,
            workers: vec![discovery, worker],
        })
    }
}
impl Drop for Invitation {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(s) = self.active.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}
#[allow(clippy::too_many_arguments)] // 登録の1接続に必要な状態をまとめて渡す
/// コードを一度も試さずに切れた接続(候補確認の probe・ポート走査)を、呼び出し側が
/// 試行に数えない種別へ写す。相手が FIN で閉じるか RST で切るかはタイミング次第で、
/// UnexpectedEof / ConnectionReset / BrokenPipe のどれでも返りうる。そのため種類では
/// なく「1 バイトも届いていないこと」で判定する。1 バイトでも届いていれば、途中で
/// 切れた正当なクライアントや不正なフレームなので、そのまま返して試行に数えさせる
fn untried_connection(e: io::Error, received_anything: bool) -> io::Error {
    if !received_anything
        && matches!(
            e.kind(),
            io::ErrorKind::UnexpectedEof
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::BrokenPipe
        )
    {
        io::Error::new(io::ErrorKind::ConnectionAborted, "probe-only connection")
    } else {
        e
    }
}

fn serve_one(
    s: TcpStream,
    peer: SocketAddr,
    code: &str,
    id: &str,
    registry: &std::sync::Arc<crate::registry::DeviceRegistry>,
    port: u16,
    stop: &AtomicBool,
    until: Instant,
    session_until: SystemTime,
    server_name: &str,
    ask: &AskFn,
) -> io::Result<()> {
    let mut wire = Wire::new(s, stop, until)?;
    // 最初のフレーム(SPAKE2/SAS の開始)を1つも送らずに切った相手は候補確認の
    // probe 等。通常の失敗試行(保存失敗で途中切断する正当なクライアント)と
    // 区別できるよう、専用の種別で返す(呼び出し側は試行に数えない)
    if let Err(e) = wire.send(id.as_bytes()) {
        return Err(untried_connection(e, wire.received != 0));
    }
    let incoming = match wire.receive() {
        Ok(v) => v,
        Err(e) => return Err(untried_connection(e, wire.received != 0)),
    };
    if incoming.starts_with(SAS_MARK) {
        return serve_sas(
            wire,
            &incoming,
            peer,
            id,
            registry,
            port,
            stop,
            session_until,
            server_name,
            ask,
        );
    }
    let (state, message) = Spake2::<Ed25519Group>::start_b(
        &Password::new(code.as_bytes()),
        &Identity::new(b"knit-windows-v1"),
        &Identity::new(id.as_bytes()),
    );
    wire.send(&message)?;
    let key = state
        .finish(&incoming)
        .map_err(|_| invalid("invalid PAKE message"))?;
    let mut channel = Channel::handshake(wire, &key, false)?;
    // 6桁コード方式では相手の名前を受け取らない。台帳には仮の名前で載せ、
    // 初回接続の hello(note_seen)で本名へ更新する
    serve_credential(
        &mut channel,
        registry,
        "登録した端末",
        port,
        stop,
        session_until,
    )
}

/// 認証済みの暗号化経路で長期キーを渡す(6桁方式と承認方式で共通)。
/// 渡すのは master そのものではなく、この端末専用に導出したトークン。
/// 台帳へは "saved" ack を待たずにコミットする(ack が落ちても「相手は保存済み・
/// 台帳なし」の二度と繋がらない不整合を避ける。保存されなかったエントリは
/// UI から掃除する)
fn serve_credential(
    channel: &mut Channel,
    registry: &std::sync::Arc<crate::registry::DeviceRegistry>,
    name: &str,
    port: u16,
    stop: &AtomicBool,
    until: SystemTime,
) -> io::Result<()> {
    // Authenticated transport proves possession of the PAKE key on both sides.
    if channel.receive()? != b"ready" {
        return Err(invalid("invalid confirmation"));
    }
    check_active(stop, until)?;
    let enrolled = registry.enroll(name)?;
    channel.send(
        &serde_json::to_vec(&Credential {
            token: enrolled.token,
            port,
        })
        .map_err(invalid)?,
    )?;
    if channel.receive()? != b"saved" {
        return Err(invalid("credential not saved"));
    }
    check_active(stop, until)?;
    channel.send(b"complete")
}

fn random32() -> io::Result<[u8; 32]> {
    // OS の乱数(Android を含む全 OS)。取得できなければ失敗し、弱い乱数へは落とさない
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|_| invalid("entropy unavailable"))?;
    Ok(bytes)
}
/// 確認番号を選ぶ画面用の候補。本物の番号と、無関係な3つの番号を混ぜて並べ替える。
/// 相手の画面を見ずに押しても、当たるのは1/4になる。
pub fn number_choices(sas: &str) -> io::Result<Vec<String>> {
    let mut list = vec![sas.to_string()];
    while list.len() < 4 {
        let bytes = random32()?;
        for pair in bytes.chunks(2) {
            let n = format!("{:04}", u16::from_be_bytes([pair[0], pair[1]]) % 10_000);
            if list.len() < 4 && !list.contains(&n) {
                list.push(n);
            }
        }
    }
    // Fisher-Yates(乱数を都度取り直す)
    for i in (1..list.len()).rev() {
        let j = (random32()?[0] as usize) % (i + 1);
        list.swap(i, j);
    }
    Ok(list)
}
fn public_of(secret: &[u8; 32]) -> [u8; 32] {
    X25519_BASEPOINT.mul_clamped(*secret).to_bytes()
}
fn shared_secret(secret: &[u8; 32], peer_public: &[u8; 32]) -> io::Result<[u8; 32]> {
    let shared = MontgomeryPoint(*peer_public)
        .mul_clamped(*secret)
        .to_bytes();
    // 位数の小さい点(全ゼロの共有値)は、相手が鍵交換を無効にしようとしている
    if shared == [0; 32] {
        return Err(invalid("weak key exchange"));
    }
    Ok(shared)
}
/// 先に鍵を約束する(コミット)。確認番号を都合のよい値に合わせるための鍵の総当たりを防ぐ。
fn commitment(public: &[u8; 32], nonce: &[u8; 16]) -> [u8; 32] {
    let mut h = Blake2s256::new();
    h.update(b"knit-sas-commit-v1");
    h.update(public);
    h.update(nonce);
    h.finalize().into()
}
/// 両方の公開値から、画面に出す4桁の確認番号と、以降の暗号化に使う鍵を導く。
fn sas_and_key(
    id: &[u8],
    a: (&[u8; 32], &[u8; 16]),
    b: (&[u8; 32], &[u8; 16]),
    shared: &[u8; 32],
) -> (String, [u8; 32]) {
    let mut h = Blake2s256::new();
    h.update(b"knit-sas-v1");
    h.update((id.len() as u16).to_be_bytes());
    h.update(id);
    h.update(a.0);
    h.update(a.1);
    h.update(b.0);
    h.update(b.1);
    let transcript: [u8; 32] = h.finalize().into();
    let n = u32::from_be_bytes([transcript[0], transcript[1], transcript[2], transcript[3]]);
    let mut k = Blake2s256::new();
    k.update(b"knit-sas-key-v1");
    k.update(shared);
    k.update(transcript);
    (format!("{:04}", n % 10_000), k.finalize().into())
}

/// 承認方式の受け側(Mac)。相手の名前と確認番号を持ち主に見せ、許可された時だけ長期キーを渡す。
#[allow(clippy::too_many_arguments)]
fn serve_sas(
    mut wire: Wire,
    first: &[u8],
    peer: SocketAddr,
    id: &str,
    registry: &std::sync::Arc<crate::registry::DeviceRegistry>,
    port: u16,
    stop: &AtomicBool,
    session_until: SystemTime,
    server_name: &str,
    ask: &AskFn,
) -> io::Result<()> {
    // 約束の照合が済むまでは、通常の短い期限のまま(黙って居座る接続に待ち受けを塞がせない)
    let body = &first[SAS_MARK.len()..];
    if body.len() < 32 || body.len() > 32 + 64 {
        return Err(invalid("invalid approval request"));
    }
    let commit: [u8; 32] = body[..32].try_into().unwrap();
    let client_name = safe_name(&String::from_utf8_lossy(&body[32..]));
    let secret = random32()?;
    let public = public_of(&secret);
    let nonce_b: [u8; 16] = random32()?[..16].try_into().unwrap();
    let mut msg2 = Vec::with_capacity(48 + server_name.len());
    msg2.extend_from_slice(&public);
    msg2.extend_from_slice(&nonce_b);
    msg2.extend_from_slice(clamp_name_bytes(server_name, 64).as_bytes());
    wire.send(&msg2)?;
    let msg3 = wire.receive()?;
    if msg3.len() != 48 {
        return Err(invalid("invalid approval reveal"));
    }
    let pk_a: [u8; 32] = msg3[..32].try_into().unwrap();
    let nonce_a: [u8; 16] = msg3[32..].try_into().unwrap();
    if commitment(&pk_a, &nonce_a) != commit {
        return Err(invalid("commitment mismatch"));
    }
    let shared = shared_secret(&secret, &pk_a)?;
    let (sas, key) = sas_and_key(
        id.as_bytes(),
        (&pk_a, &nonce_a),
        (&public, &nonce_b),
        &shared,
    );
    // ここから先は、人が判断する時間を見込んで期限を延ばす(登録全体の期限は超えない)。
    // 承認の期限(session_until)は壁時計。ワイヤの IO 期限はその残りを単調時計へ写す
    let session_left = remaining(session_until, SystemTime::now());
    wire.until = Instant::now() + (APPROVAL_WINDOW + Duration::from_secs(10)).min(session_left);
    let probe = wire.socket.try_clone()?;
    let alive = move || {
        let mut byte = [0u8; 1];
        match probe.peek(&mut byte) {
            Ok(0) => false,
            Ok(_) => true,
            Err(e) => {
                e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::Interrupted
            }
        }
    };
    if !ask(client_name.clone(), sas, peer, &alive)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "not approved",
        ));
    }
    check_active(stop, session_until)?;
    let mut channel = Channel::handshake(wire, &key, false)?;
    serve_credential(
        &mut channel,
        registry,
        &client_name,
        port,
        stop,
        session_until,
    )
}

/// 承認方式の依頼側(Windows・Android)が、確認番号を出した状態で待っている接続。
/// 持ち主が番号を見比べて `confirm` を呼ぶと登録が完了する。捨てる(drop)と取り消す。
pub struct Pending {
    socket: TcpStream,
    cancelled: Arc<AtomicBool>,
    address: SocketAddr,
    key: [u8; 32],
    /// 両方の画面に出る4桁の確認番号
    pub sas: String,
    /// 相手(Mac)の名前
    pub server_name: String,
}
impl Pending {
    /// 相手(Mac)のアドレス。画面に出して、心当たりのある相手か確かめてもらう
    pub fn peer(&self) -> SocketAddr {
        self.address
    }
    /// 番号が一致すると持ち主が確認した。Mac 側の許可も得られた時に、長期キーを受け取って保存する。
    pub fn confirm(
        self,
        preserve_existing: bool,
        save: impl FnOnce(&str, SocketAddr) -> io::Result<()>,
    ) -> io::Result<String> {
        let Pending {
            socket,
            cancelled,
            address,
            key,
            ..
        } = self;
        // 承認の期限は壁時計(スリープ中も進み、眠っている間に延命されない)。
        // ワイヤの IO 期限は同じ長さを単調時計で測る(ワイヤは Instant の原則)
        let session_until = SystemTime::now() + APPROVAL_WINDOW + Duration::from_secs(10);
        let io_until = Instant::now() + APPROVAL_WINDOW + Duration::from_secs(10);
        (|| {
            let wire = Wire::new(socket, &cancelled, io_until)?;
            let mut channel = Channel::handshake(wire, &key, true)?;
            client_credential(
                &mut channel,
                address,
                preserve_existing,
                &cancelled,
                session_until,
                save,
            )
        })()
        .map_err(|e| with_stage(Stage::Approval, e))
    }
}

/// 承認方式を依頼する。相手が見つかったら自動で呼んでよい(持ち主が確認するまで何も保存されない)。
pub fn request_approval(
    address: SocketAddr,
    my_name: &str,
    cancelled: Arc<AtomicBool>,
) -> io::Result<Pending> {
    check_active(&cancelled, SystemTime::now() + IO_TIMEOUT)
        .map_err(|e| with_stage(Stage::Connect, e))?;
    let s = TcpStream::connect_timeout(&address, Duration::from_secs(3))
        .map_err(|e| with_stage(Stage::Connect, e))?;
    let until = Instant::now() + Duration::from_secs(20);
    let mut wire = Wire::new(s, &cancelled, until).map_err(|e| with_stage(Stage::Invitation, e))?;
    let id = wire
        .receive()
        .map_err(|e| with_stage(Stage::Invitation, e))?;
    if id.len() != 64 || !id.iter().all(u8::is_ascii_hexdigit) {
        return Err(with_stage(Stage::Invitation, invalid("unknown invitation")));
    }
    (|| {
        let secret = random32()?;
        let public = public_of(&secret);
        let nonce_a: [u8; 16] = random32()?[..16].try_into().unwrap();
        let name = safe_name(my_name);
        let mut msg1 = Vec::from(SAS_MARK);
        msg1.extend_from_slice(&commitment(&public, &nonce_a));
        msg1.extend_from_slice(clamp_name_bytes(&name, 64).as_bytes());
        wire.send(&msg1)?;
        let msg2 = wire.receive()?;
        if msg2.len() < 48 || msg2.len() > 48 + 64 {
            return Err(invalid("invalid approval response"));
        }
        let pk_b: [u8; 32] = msg2[..32].try_into().unwrap();
        let nonce_b: [u8; 16] = msg2[32..48].try_into().unwrap();
        let server_name = safe_name(&String::from_utf8_lossy(&msg2[48..]));
        let mut msg3 = Vec::with_capacity(48);
        msg3.extend_from_slice(&public);
        msg3.extend_from_slice(&nonce_a);
        wire.send(&msg3)?;
        let shared = shared_secret(&secret, &pk_b)?;
        let (sas, key) = sas_and_key(&id, (&public, &nonce_a), (&pk_b, &nonce_b), &shared);
        let socket = wire.socket;
        Ok(Pending {
            socket,
            cancelled: cancelled.clone(),
            address,
            key,
            sas,
            server_name,
        })
    })()
    .map_err(|e| with_stage(Stage::Exchange, e))
}

/// The caller persists only after authenticated decryption. A save failure never
/// emits a success acknowledgement. The returned token is never the short code.
pub fn enroll(
    address: SocketAddr,
    code: &str,
    save: impl FnOnce(&str, SocketAddr) -> io::Result<()>,
) -> io::Result<String> {
    enroll_cancellable(address, code, Arc::new(AtomicBool::new(false)), save)
}

pub fn enroll_cancellable(
    address: SocketAddr,
    code: &str,
    cancelled: Arc<AtomicBool>,
    save: impl FnOnce(&str, SocketAddr) -> io::Result<()>,
) -> io::Result<String> {
    enroll_impl(address, code, cancelled, false, save)
}

/// Android's Keystore-backed store can preserve an existing env key exactly.
/// The same PAKE, Noise, expiration, attempt limit and save acknowledgement apply.
pub fn enroll_existing_key(
    address: SocketAddr,
    code: &str,
    save: impl FnOnce(&str, SocketAddr) -> io::Result<()>,
) -> io::Result<String> {
    enroll_impl(address, code, Arc::new(AtomicBool::new(false)), true, save)
}

fn enroll_impl(
    address: SocketAddr,
    code: &str,
    cancelled: Arc<AtomicBool>,
    preserve_existing: bool,
    save: impl FnOnce(&str, SocketAddr) -> io::Result<()>,
) -> io::Result<String> {
    let code = parse_code(code).map_err(|e| with_stage(Stage::Exchange, e))?;
    check_active(&cancelled, SystemTime::now() + IO_TIMEOUT)
        .map_err(|e| with_stage(Stage::Connect, e))?;
    let s = TcpStream::connect_timeout(&address, Duration::from_secs(3))
        .map_err(|e| with_stage(Stage::Connect, e))?;
    // ワイヤの IO 期限(Instant)と、この登録試行の期限(壁時計)を分けて持つ
    let io_until = Instant::now() + Duration::from_secs(20);
    let session_until = SystemTime::now() + Duration::from_secs(20);
    let mut wire =
        Wire::new(s, &cancelled, io_until).map_err(|e| with_stage(Stage::Invitation, e))?;
    let id = wire
        .receive()
        .map_err(|e| with_stage(Stage::Invitation, e))?;
    if id.len() != 64 || !id.iter().all(u8::is_ascii_hexdigit) {
        return Err(with_stage(Stage::Invitation, invalid("unknown invitation")));
    }
    (|| {
        let (state, message) = Spake2::<Ed25519Group>::start_a(
            &Password::new(code.as_bytes()),
            &Identity::new(b"knit-windows-v1"),
            &Identity::new(&id),
        );
        wire.send(&message)?;
        let key = state
            .finish(&wire.receive()?)
            .map_err(|_| invalid("invalid PAKE message"))?;
        let mut channel = Channel::handshake(wire, &key, true)?;
        client_credential(
            &mut channel,
            address,
            preserve_existing,
            &cancelled,
            session_until,
            save,
        )
    })()
    .map_err(|e| with_stage(Stage::Exchange, e))
}
/// 認証済みの暗号化経路で長期キーを受け取って保存する(6桁方式と承認方式で共通)。
fn client_credential(
    channel: &mut Channel,
    address: SocketAddr,
    preserve_existing: bool,
    cancelled: &AtomicBool,
    until: SystemTime,
    save: impl FnOnce(&str, SocketAddr) -> io::Result<()>,
) -> io::Result<String> {
    channel.send(b"ready")?;
    let credential: Credential = serde_json::from_slice(&channel.receive()?).map_err(invalid)?;
    let token = if preserve_existing {
        credentials::validate_transport_key(&credential.token)?;
        credential.token.clone()
    } else {
        credentials::parse_key(&credential.token)?
    };
    if token != credential.token || credential.port == 0 {
        return Err(invalid("unsupported credential"));
    }
    check_active(cancelled, until)?;
    save(&token, SocketAddr::new(address.ip(), credential.port))
        .map_err(|e| with_stage(Stage::Save, e))?;
    // Persistence succeeded: a lost final acknowledgement must not invite an
    // overwrite on retry. The normal authenticated connection completes recovery.
    let _ = channel.send(b"saved");
    let _ = channel.receive();
    Ok(token)
}
/// Nonblocking records with an absolute deadline. On Windows, shutdown of a
/// duplicate socket need not abort an already pending blocking recv. Checking
/// cancellation between nonblocking reads avoids relying on that OS behavior.
struct Wire<'a> {
    socket: TcpStream,
    cancelled: &'a AtomicBool,
    until: Instant,
    /// 相手から届いたバイト数。コードを試す前に切れた接続(候補確認の probe・
    /// ポート走査)を、途中で切れた正当なクライアントと見分けるために数える
    received: usize,
}
impl<'a> Wire<'a> {
    fn new(socket: TcpStream, cancelled: &'a AtomicBool, until: Instant) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        socket.set_nodelay(true)?;
        Ok(Self {
            socket,
            cancelled,
            until,
            received: 0,
        })
    }
    /// ワイヤの IO 期限(Instant)とキャンセルの判定。招待・承認の期限(壁時計)とは
    /// 分離しており、こちらは1レコードの送受信が猶予内かだけを見る
    fn io_active(&self) -> io::Result<()> {
        if self.cancelled.load(Ordering::SeqCst) || Instant::now() >= self.until {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "invitation closed",
            ));
        }
        Ok(())
    }
    fn read_exact(&mut self, data: &mut [u8]) -> io::Result<()> {
        let mut offset = 0;
        while offset < data.len() {
            self.io_active()?;
            match self.socket.read(&mut data[offset..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "enrollment peer closed",
                    ))
                }
                Ok(n) => {
                    offset += n;
                    self.received += n;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        if data.is_empty() || data.len() > 1024 {
            return Err(invalid("invalid enrollment frame length"));
        }
        let mut bytes = Vec::with_capacity(2 + data.len());
        bytes.extend_from_slice(&(data.len() as u16).to_be_bytes());
        bytes.extend_from_slice(data);
        let mut offset = 0;
        while offset < bytes.len() {
            self.io_active()?;
            match self.socket.write(&bytes[offset..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "enrollment peer closed",
                    ))
                }
                Ok(n) => offset += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    fn receive(&mut self) -> io::Result<Vec<u8>> {
        let mut length = [0; 2];
        self.read_exact(&mut length)?;
        let length = u16::from_be_bytes(length) as usize;
        if length == 0 || length > 1024 {
            return Err(invalid("invalid enrollment frame length"));
        }
        let mut bytes = vec![0; length];
        self.read_exact(&mut bytes)?;
        Ok(bytes)
    }
}
/// Same Noise pattern/library as the normal connection, with a PAKE-derived
/// 256-bit PSK, a distinct prologue and small deadline-aware enrollment records.
struct Channel<'a> {
    wire: Wire<'a>,
    state: snow::TransportState,
}
impl<'a> Channel<'a> {
    fn handshake(mut wire: Wire<'a>, key: &[u8], initiator: bool) -> io::Result<Self> {
        let key: &[u8; 32] = key.try_into().map_err(invalid)?;
        let builder = snow::Builder::new(
            "Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s"
                .parse()
                .map_err(invalid)?,
        )
        .prologue(LABEL)
        .map_err(invalid)?
        .psk(0, key)
        .map_err(invalid)?;
        let mut state = if initiator {
            builder.build_initiator()
        } else {
            builder.build_responder()
        }
        .map_err(invalid)?;
        let mut buffer = [0; 1024];
        if initiator {
            let size = state.write_message(&[], &mut buffer).map_err(invalid)?;
            wire.send(&buffer[..size])?;
            state
                .read_message(&wire.receive()?, &mut buffer)
                .map_err(|_| invalid("code authentication failed"))?;
        } else {
            state
                .read_message(&wire.receive()?, &mut buffer)
                .map_err(|_| invalid("code authentication failed"))?;
            let size = state.write_message(&[], &mut buffer).map_err(invalid)?;
            wire.send(&buffer[..size])?;
        }
        Ok(Self {
            wire,
            state: state.into_transport_mode().map_err(invalid)?,
        })
    }
    fn send(&mut self, plaintext: &[u8]) -> io::Result<()> {
        let mut ciphertext = [0; 1024];
        let size = self
            .state
            .write_message(plaintext, &mut ciphertext)
            .map_err(invalid)?;
        self.wire.send(&ciphertext[..size])
    }
    fn receive(&mut self) -> io::Result<Vec<u8>> {
        let ciphertext = self.wire.receive()?;
        let mut plaintext = vec![0; 1024];
        let size = self
            .state
            .read_message(&ciphertext, &mut plaintext)
            .map_err(invalid)?;
        plaintext.truncate(size);
        Ok(plaintext)
    }
}

fn safe_name(name: &str) -> String {
    crate::proto::safe_peer_name(name)
}

/// 登録ビーコンと承認方式で名乗る表示名。LAN 全体に見えるため、環境変数
/// (COMPUTERNAME/HOSTNAME)の実名ではなく OS の分かる匿名ラベルを返す。
/// 相手がどの Mac かは確認番号とアドレスで確かめる
fn beacon_name() -> String {
    if cfg!(target_os = "macos") {
        "Knit (Mac)".into()
    } else if cfg!(target_os = "windows") {
        "Knit (Windows)".into()
    } else {
        "Knit".into()
    }
}

/// SAS ワイヤに載せる名前は 64 バイト上限(受信側の検査値)。UTF-8 の文字境界を
/// 壊さず切詰める。切らないと長い・非 ASCII の端末名で承認が毎回拒否され、
/// 3 回の失敗で Locked になる
fn clamp_name_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    &s[..cut]
}

/// ビーコン応答者の本物さを確かめる TCP 接続の上限。LAN 内の RST は即返るため
/// 300ms で十分(到達不能な応答者はこの上限で打ち切られる)
const PROBE_TIMEOUT: Duration = Duration::from_millis(300);

/// アドレスの TCP ポートが開いているか(接続確立のみ・すぐ閉じる)。
/// ビーコン(ASK への UDP 応答)は平文で誰でも返せるため、応答だけを信じて
/// 候補へ載せると、6桁コード経路で偽の Mac を一覧へ出される。応答者が
/// 本物の招待(登録待ち受けの TCP)を持つかを接続で確かめてから載せる
fn tcp_port_open(addr: SocketAddr, timeout: Duration) -> bool {
    TcpStream::connect_timeout(&addr, timeout).is_ok()
}

pub fn discover() -> io::Result<Vec<Candidate>> {
    discover_at(
        SocketAddr::from(([255, 255, 255, 255], PORT)),
        Duration::from_millis(900),
    )
}
fn discover_at(target: SocketAddr, wait: Duration) -> io::Result<Vec<Candidate>> {
    discover_probe(target, wait, PORT)
}
/// discover_at の実体。probe_port は応答者の登録待ち受け(TCP)の確認先で、
/// 本番は pairing::PORT 固定。テストは任意ポートの招待と合わせる
fn discover_probe(
    target: SocketAddr,
    wait: Duration,
    probe_port: u16,
) -> io::Result<Vec<Candidate>> {
    let s = UdpSocket::bind("0.0.0.0:0")?;
    s.set_broadcast(true)?;
    s.send_to(ASK, target)?;
    let until = Instant::now() + wait;
    let mut found = Vec::new();
    let mut data = [0; 512];
    while let Some(left) = until
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
    {
        s.set_read_timeout(Some(left))?;
        match s.recv_from(&mut data) {
            Ok((n, from)) if crate::net::is_allowed(from.ip()) => {
                if let Ok(b) = serde_json::from_slice::<Beacon>(&data[..n]) {
                    // ペアリング待ち受けポートが開いている応答者だけを候補へ
                    // 載せる: ビーコンだけ鳴らす偽装を排除する
                    if b.version == 1
                        && !found.iter().any(|p: &Candidate| p.address == from)
                        && found.len() < 32
                        && tcp_port_open(
                            SocketAddr::new(from.ip(), probe_port),
                            PROBE_TIMEOUT.min(left),
                        )
                    {
                        found.push(Candidate {
                            name: safe_name(&b.name),
                            address: from,
                        });
                    }
                }
            }
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                break
            }
            // 閉じたポートへ送った後の recv には、Windows が ICMP 到達不能を
            // WSAECONNRESET、Linux が ECONNREFUSED として返す。応答しない相手が
            // 1 台いただけで探索全体を失敗させない(他の応答者は拾い続ける)
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionRefused
                ) => {}
            Err(e) => return Err(e),
        }
    }
    found.sort_by_key(|p| p.address);
    Ok(found)
}
/// IP input is a connection hint, never an authentication credential.
pub fn manual_address(input: &str) -> io::Result<SocketAddr> {
    let ip: IpAddr = input.trim().parse().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "相手のIPアドレスを入力してください。",
        )
    })?;
    if !ip.is_ipv4()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip == IpAddr::V4(std::net::Ipv4Addr::BROADCAST)
    {
        return Err(invalid("invalid peer address"));
    }
    Ok(SocketAddr::new(ip, PORT))
}

#[cfg(test)]
mod tests {
    #[test]
    fn invitation_remaining_runs_on_the_wall_clock_so_sleep_cannot_extend_it() {
        let created = SystemTime::UNIX_EPOCH;
        let until = created + LIFETIME;
        // 通常の経過: 残りは減っていく
        assert_eq!(
            remaining(until, created + Duration::from_secs(100)),
            Duration::from_secs(200)
        );
        // スリープ相当: 単調時計が止まっていても壁時計が LIFETIME 進めば失効する
        assert_eq!(remaining(until, created + LIFETIME), Duration::ZERO);
        assert_eq!(
            remaining(until, created + LIFETIME + Duration::from_secs(1)),
            Duration::ZERO,
            "眠っていた分だけ確実に失効(延命しない)"
        );
        // 承認窓も同じ壁時計の計算に乗る
        let approved_at = created + Duration::from_secs(299);
        assert_eq!(
            remaining(until, approved_at + APPROVAL_WINDOW),
            Duration::ZERO
        );
    }

    #[test]
    fn beacon_name_is_an_anonymous_label_without_the_host_name() {
        let name = beacon_name();
        assert!(name == "Knit (Mac)" || name == "Knit (Windows)" || name == "Knit");
        // 環境変数の端末名(COMPUTERNAME/HOSTNAME)がビーコンに漏れない
        for var in ["COMPUTERNAME", "HOSTNAME"] {
            if let Ok(host) = std::env::var(var) {
                assert!(!name.contains(&host), "beacon に端末名を載せない: {name}");
            }
        }
    }

    /// ビーコン応答だけの偽装は候補へ出ない: 応答者の登録待ち受け(TCP)が
    /// 開いている場合だけ候補に載る。6桁コード経路で偽の Mac を一覧へ
    /// 出される攻撃の排除(偽が本物のポートも開くなら SAS/コードの検証が担う)
    #[test]
    fn discovery_requires_an_open_pairing_port_not_just_a_beacon_reply() {
        // 偽ビーコン: ASK には正しい形式の Beacon(version=1)を返すが、
        // 登録待ち受けの TCP を持たない。確認ポートは偽の待ち受けと同じに
        // 向けても、その TCP が閉じていれば候補へ出ない
        let fake = UdpSocket::bind("127.0.0.1:0").unwrap();
        let fake_addr = fake.local_addr().unwrap();
        let beacon = serde_json::to_vec(&Beacon {
            version: 1,
            name: "Knit (Mac)".into(),
        })
        .unwrap();
        let responder = thread::spawn(move || {
            let mut buf = [0; 128];
            if let Ok((n, from)) = fake.recv_from(&mut buf) {
                if &buf[..n] == ASK {
                    let _ = fake.send_to(&beacon, from);
                }
            }
        });
        // 偽の UDP ポートと同じ番号の TCP が閉じていることを自分で確かめる
        //(同番号を bind して直ぐ閉じれば、誰も listen していない状態を作れる)
        if TcpListener::bind(fake_addr).is_ok() {
            let found =
                discover_probe(fake_addr, Duration::from_millis(600), fake_addr.port()).unwrap();
            assert!(
                found.is_empty(),
                "TCP を持たない応答者は候補へ出ない: {found:?}"
            );
        }
        responder.join().unwrap();

        // 本物: 招待(TCP+UDP が同ポート)を立てると同じ探索で候補に載る
        let (invitation, real_addr, _token) = invitation(Duration::from_secs(30));
        let found =
            discover_until(real_addr, real_addr.port(), 1, Duration::from_secs(10)).unwrap();
        assert_eq!(found.len(), 1, "待ち受けを持つ応答者は候補へ出る");
        assert_eq!(found[0].address, real_addr);
        assert_eq!(found[0].name, beacon_name());
        drop(invitation);
    }

    /// tcp_port_open: 接続確立のみで判定する(開いたソケットはすぐ閉じる)
    #[test]
    fn tcp_port_open_reports_listener_availability() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let open = listener.local_addr().unwrap();
        assert!(tcp_port_open(open, Duration::from_secs(2)));
        // 閉じたポート: bind→drop で確実に閉じたアドレスを作る
        let held = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed = held.local_addr().unwrap();
        drop(held);
        assert!(!tcp_port_open(closed, Duration::from_secs(2)));
        let _ = listener;
    }

    #[test]
    fn sas_name_clamp_keeps_utf8_boundaries_within_the_64_byte_wire_limit() {
        assert_eq!(clamp_name_bytes("abcdefghij", 64).len(), 10);
        let long_ascii: String = "a".repeat(100);
        assert_eq!(clamp_name_bytes(&long_ascii, 64).len(), 64);
        // 日本語(3バイト/文字)は境界で割らない。63バイト=21文字まで載る
        let jp = "あ".repeat(40);
        assert_eq!(clamp_name_bytes(&jp, 64), "あ".repeat(21));
        assert_eq!(clamp_name_bytes("", 64), "");
    }

    use super::*;
    use crate::registry::DeviceRegistry;

    fn fresh_dir(tag: &str) -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "knit-pairing-{}-{}-{tag}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn invitation(lifetime: Duration) -> (Invitation, SocketAddr, std::sync::Arc<DeviceRegistry>) {
        // master は台帳経由でだけ使う(招待が配るのは登録ごとの導出トークン)
        let registry = std::sync::Arc::new(
            DeviceRegistry::open(&fresh_dir("invite"), &credentials::generate().unwrap()).unwrap(),
        );
        // Reserve a test port by obtaining the address after bind in a test-only helper.
        // **Windows の CI ランナー**では、解放直後のポートへの再 bind が
        // WSAEACCES(10013, PermissionDenied)で拒否されることがある(Hyper-V/WinNAT が
        // 予約している範囲に当たるため)。ポートは毎回変わるので、数回試してから落とす
        let mut last: Option<io::Error> = None;
        for _ in 0..15 {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            drop(listener);
            match Invitation::bind(addr, registry.clone(), 24900, lifetime) {
                Ok(invitation) => return (invitation, addr, registry),
                Err(e) => last = Some(e),
            }
        }
        panic!("テスト用ポートを確保できません(15回試行): {last:?}");
    }

    /// ビーコンが届くまで短い探索を繰り返す。固定の待ち時間(150ms など)で
    /// 打ち切ると、全テストを並列に走らせてマシンが混んでいるときに応答を
    /// 取りこぼして落ちる。**待ち時間を伸ばすのではなく、受信完了で抜ける**
    /// 形にして、届かなかった場合だけ deadline で打ち切る(呼び出し側の
    /// アサートが「何も届かなかった」として失敗する)。
    fn discover_until(
        target: SocketAddr,
        probe_port: u16,
        want: usize,
        deadline: Duration,
    ) -> io::Result<Vec<Candidate>> {
        let end = Instant::now() + deadline;
        loop {
            // 1 回ごとに ASK を送り直す(取りこぼしの再試行を兼ねる)
            let found = discover_probe(target, Duration::from_millis(250), probe_port)?;
            if found.len() >= want || Instant::now() >= end {
                return Ok(found);
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn code_and_frame_validation() {
        assert_eq!(parse_code("123 456").unwrap(), "123456");
        for bad in ["", "12345", "1234567", "１２３４５６", "123\n456", "abcdef"] {
            assert!(parse_code(bad).is_err());
        }
        assert!(frame_read(&mut &b"\xff\xff"[..]).is_err());
        assert!(manual_address("127.0.0.1").is_ok());
        assert!(manual_address("localhost\nTOKEN=x").is_err());
    }
    #[test]
    fn pairing_success_is_single_use_and_discovery_exposes_no_secret() {
        // 探索は受信完了で抜けるが、届かない場合の待ちが招待の寿命を
        // 超えないよう余裕を持たせる(10 秒だと期限切れと競合する)
        let (i, addr, registry) = invitation(Duration::from_secs(30));
        // 確認ポートは招待と同じポートに向ける(本番の discover が pairing::PORT
        // を向くのと同じ構成。ビーコンと TCP 待ち受けが同一ポートで揃う)
        let found = discover_until(addr, addr.port(), 1, Duration::from_secs(10)).unwrap();
        assert_eq!(found.len(), 1);
        // ビーコンは端末名ではなく匿名ラベルで応答する(LAN 全体に見えるため)
        assert_eq!(found[0].name, beacon_name());
        let beacon = serde_json::to_string(&found).unwrap();
        assert!(!beacon.contains(&i.code));
        let received = enroll(addr, &i.code, |key, peer| {
            assert!(
                credentials::parse_key(key).is_ok(),
                "受け取るのは正規の64桁hex鍵"
            );
            assert_eq!(peer.port(), 24900);
            Ok(())
        })
        .unwrap();
        // 渡るのは master ではなく、台帳に載ったこの端末専用の導出トークン
        let tokens = registry.device_tokens();
        assert_eq!(tokens.len(), 1, "登録で台帳に1台載る");
        assert_eq!(received, tokens[0].1);
        // 登録後のビーコンにも鍵材料は出ない(表示は匿名ラベルのまま)
        let after = discover_until(addr, addr.port(), 1, Duration::from_secs(10)).unwrap();
        let beacon2 = serde_json::to_string(&after).unwrap();
        assert!(
            !beacon2.contains(&tokens[0].1),
            "導出トークンはビーコンに漏れない"
        );
        assert!(!beacon2.contains(&received));
        // 通常は 0.3 秒ほどで届く。全テストを並列に走らせるとマシンが混むため
        // 余裕を持たせる(2秒だと手元の並列実行でも落ちることがあった。CI の
        // ランナーはさらに遅い)。届かないこと自体は従来どおり失敗にする
        let event = i
            .events
            .recv_timeout(Duration::from_secs(10))
            .expect("登録イベントが届くこと");
        assert!(
            matches!(event, Event::Registered(_)),
            "登録イベントが届くこと(受信: {event:?})"
        );
        assert!(enroll(addr, &i.code, |_, _| panic!("must not save twice")).is_err());
    }

    /// 候補確認の probe は接続だけして id フレームを読まずに切る(本番の
    /// tcp_port_open と同じ形)。コードを一度も送っていないので試行に数えては
    /// ならない。相手が FIN で閉じるか RST で切るかはタイミング次第で、返る
    /// 種別が UnexpectedEof / ConnectionReset / BrokenPipe と揺れる。probe が
    /// 1 回でも数えられていれば、続く誤コードの残り回数がずれる(イベント列の
    /// 最後が AttemptFailed(2) でなくなる)ので、それで検出する
    #[test]
    fn silent_candidate_probes_never_consume_enrollment_attempts() {
        let (i, addr, _) = invitation(Duration::from_secs(10));
        for _ in 0..6 {
            assert!(tcp_port_open(addr, Duration::from_secs(2)));
        }
        let wrong = if i.code == "000000" {
            "111111"
        } else {
            "000000"
        };
        assert!(enroll(addr, wrong, |_, _| panic!("wrong code must not save")).is_err());
        // probe 分の AttemptFailed が混ざっていれば最後のイベントが変わる
        let mut last = None;
        while let Ok(event) = i.events.recv_timeout(Duration::from_millis(300)) {
            last = Some(event);
        }
        // コードを試したのは 1 回だけ = MAX_ATTEMPTS(3) - 1 = 残り 2 回
        assert_eq!(last, Some(Event::AttemptFailed(2)));
    }

    #[test]
    fn a_connection_that_sent_nothing_is_never_counted_as_an_attempt() {
        // FIN / RST / 途中の切断はタイミングで種別が変わる。どれも試行に数えない
        for kind in [
            io::ErrorKind::UnexpectedEof,
            io::ErrorKind::ConnectionAborted,
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::BrokenPipe,
        ] {
            let e = untried_connection(io::Error::from(kind), false);
            assert_eq!(e.kind(), io::ErrorKind::ConnectionAborted, "{kind:?}");
        }
        // 1 バイトでも届いていれば通常の失敗(不正フレーム・途中切断)として数える
        assert_eq!(
            untried_connection(io::Error::from(io::ErrorKind::ConnectionReset), true).kind(),
            io::ErrorKind::ConnectionReset
        );
        // 期限切れ・キャンセルは probe ではない
        assert_eq!(
            untried_connection(io::Error::from(io::ErrorKind::Interrupted), false).kind(),
            io::ErrorKind::Interrupted
        );
    }
    #[test]
    fn existing_key_enrollment_preserves_bytes_without_changing_desktop_import() {
        // legacy 形式の master(長さも文字種も自由)でも、招待が配るのは
        // master から導いた正規形の端末別トークン(desktop の保存規則を壊さない)
        let master = "Legacy-Key-With-Mixed-CASE-And-Symbols+/==";
        let registry =
            std::sync::Arc::new(DeviceRegistry::open(&fresh_dir("legacy"), master).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let invitation =
            Invitation::bind(address, registry.clone(), 24900, Duration::from_secs(10)).unwrap();
        // Android の保存経路(enroll_existing_key)でも、受け取った鍵のバイトを
        // 壊さずに保存できる
        let received = enroll_existing_key(address, &invitation.code, |key, peer| {
            assert!(
                credentials::parse_key(key).is_ok(),
                "導出トークンは正規形(バイトを壊さない)"
            );
            assert_eq!(peer.port(), 24900);
            Ok(())
        })
        .unwrap();
        let tokens = registry.device_tokens();
        assert_eq!(tokens.len(), 1);
        assert_eq!(
            received, tokens[0].1,
            "保存経路を通っても台帳の導出値と同一"
        );
        assert_ne!(received, master, "master そのものは渡らない");
        assert!(matches!(
            invitation
                .events
                .recv_timeout(Duration::from_secs(2))
                .unwrap(),
            Event::Registered(_)
        ));
        for bad in [
            "123456".into(),
            "x".repeat(31),
            "x".repeat(513),
            format!("{}\n", "x".repeat(32)),
        ] {
            assert!(credentials::validate_transport_key(&bad).is_err());
        }
    }
    #[test]
    fn wrong_codes_lock_the_invitation_without_saving() {
        let (i, addr, _) = invitation(Duration::from_secs(10));
        let wrong = if i.code == "000000" {
            "111111"
        } else {
            "000000"
        };
        for left in [2, 1, 0] {
            let error = enroll(addr, wrong, |_, _| panic!("wrong code must not save")).unwrap_err();
            assert_eq!(stage_of(&error), Some(Stage::Exchange));
            let event = i.events.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(
                event,
                if left == 0 {
                    Event::Locked
                } else {
                    Event::AttemptFailed(left)
                }
            );
        }
        assert!(enroll(addr, &i.code, |_, _| panic!("locked")).is_err());
    }
    #[test]
    fn storage_failure_never_reports_registration() {
        let (i, addr, _) = invitation(Duration::from_secs(10));
        let error = enroll(addr, &i.code, |_, _| {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "test storage failure",
            ))
        })
        .unwrap_err();
        assert_eq!(stage_of(&error), Some(Stage::Save));
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            i.events.recv_timeout(Duration::from_secs(2)).unwrap(),
            Event::AttemptFailed(2)
        );
    }
    #[test]
    fn expiry_and_cancel_stop_listeners_and_active_connections() {
        let (i, addr, _) = invitation(Duration::from_millis(120));
        assert_eq!(
            i.events.recv_timeout(Duration::from_secs(2)).unwrap(),
            Event::Expired
        );
        assert!(TcpStream::connect(addr).is_err());
        drop(i);
        let (i, addr, _) = invitation(Duration::from_secs(10));
        let mut socket = TcpStream::connect(addr).unwrap();
        configure(&socket, Duration::from_secs(1)).unwrap();
        frame_read(&mut socket).unwrap();
        let now = Instant::now();
        drop(i);
        assert!(now.elapsed() < Duration::from_secs(1));
        assert!(frame_read(&mut socket).is_err());
        assert!(TcpStream::connect(addr).is_err());
    }
    #[test]
    fn malformed_peer_uses_an_attempt_without_releasing_a_credential() {
        let (i, addr, _) = invitation(Duration::from_secs(10));
        let mut peer = TcpStream::connect(addr).unwrap();
        configure(&peer, Duration::from_secs(1)).unwrap();
        frame_read(&mut peer).unwrap();
        peer.write_all(&[0xff, 0xff]).unwrap();
        assert_eq!(
            i.events.recv_timeout(Duration::from_secs(2)).unwrap(),
            Event::AttemptFailed(2)
        );
        assert!(frame_read(&mut peer).is_err());
    }
    #[test]
    fn expiry_closes_a_stalled_handshake() {
        let (i, addr, _) = invitation(Duration::from_millis(200));
        let mut peer = TcpStream::connect(addr).unwrap();
        configure(&peer, Duration::from_secs(1)).unwrap();
        frame_read(&mut peer).unwrap();
        assert!(frame_read(&mut peer).is_err());
        let mut expired = false;
        for _ in 0..2 {
            if i.events.recv_timeout(Duration::from_secs(1)).unwrap() == Event::Expired {
                expired = true;
                break;
            }
        }
        assert!(expired);
    }
    #[test]
    fn client_cancel_interrupts_a_silent_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = cancelled.clone();
        let client = thread::spawn(move || {
            enroll_cancellable(address, "123456", cancel, |_, _| {
                panic!("cancelled session must not save")
            })
        });
        let (_socket, _) = listener.accept().unwrap();
        cancelled.store(true, Ordering::SeqCst);
        let start = Instant::now();
        assert!(client.join().unwrap().is_err());
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn staged_errors_preserve_kind_and_original_cause() {
        for stage in [
            Stage::Connect,
            Stage::Invitation,
            Stage::Exchange,
            Stage::Approval,
            Stage::Save,
        ] {
            let error = with_stage(stage, io::Error::new(io::ErrorKind::TimedOut, "元のエラー"));
            assert_eq!(stage_of(&error), Some(stage));
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            assert_eq!(error.to_string(), "元のエラー");
            assert_eq!(
                error.get_ref().unwrap().source().unwrap().to_string(),
                "元のエラー"
            );
            let error = with_stage(Stage::Exchange, error);
            assert_eq!(stage_of(&error), Some(stage));
        }
        assert_eq!(stage_of(&io::Error::other("通常のエラー")), None);
    }

    #[test]
    fn connection_and_missing_invitation_report_their_stages() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        for approval in [false, true] {
            let error = if approval {
                request_approval(address, "PC", Arc::new(AtomicBool::new(false)))
                    .err()
                    .unwrap()
            } else {
                enroll(address, "123456", |_, _| unreachable!()).unwrap_err()
            };
            assert_eq!(stage_of(&error), Some(Stage::Connect));
            assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
        }
        for approval in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let server = thread::spawn(move || {
                drop(listener.accept().unwrap());
            });
            let error = if approval {
                request_approval(address, "PC", Arc::new(AtomicBool::new(false)))
                    .err()
                    .unwrap()
            } else {
                enroll(address, "123456", |_, _| unreachable!()).unwrap_err()
            };
            server.join().unwrap();
            assert_eq!(stage_of(&error), Some(Stage::Invitation));
        }
        assert_eq!(stage_of(&io::Error::other("通常のエラー")), None);
    }

    #[test]
    fn approval_storage_failure_keeps_save_stage() {
        let (invitation, address, _) = invitation(Duration::from_secs(30));
        let client = approval_client(address);
        let approval = next_approval(&invitation);
        let pending = client.join().unwrap().unwrap();
        approval.approve();
        let error = pending
            .confirm(false, |_, _| {
                Err(io::Error::new(io::ErrorKind::PermissionDenied, "保存失敗"))
            })
            .unwrap_err();
        assert_eq!(stage_of(&error), Some(Stage::Save));
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn pairing_hints_follow_stage_and_error_kind() {
        use io::ErrorKind::*;
        let cases = [
            (Some(Stage::Connect), TimedOut, "相手の端末から応答がありません。相手で Knit が起動しているか、IP アドレス、同じネットワークにいるかを確認してください。".to_string()),
            (Some(Stage::Invitation), InvalidData, "相手の端末で登録画面が開かれていません。相手の設定「接続」から「端末を登録…」を開いてください。".to_string()),
            (Some(Stage::Exchange), InvalidData, "コードが違うか、期限が切れています。相手の画面に出ている新しいコードでやり直してください。".to_string()),
            (Some(Stage::Approval), TimedOut, "相手の端末で「許可」が押されませんでした。相手の画面を確認して、もう一度やり直してください。".to_string()),
            (Some(Stage::Approval), PermissionDenied, "相手の端末で拒否されました。".to_string()),
            (Some(Stage::Save), PermissionDenied, "登録情報を保存できませんでした。Windowsのユーザーと保存先を確認してください。".to_string()),
        ];
        for (stage, kind, expected) in cases {
            assert_eq!(pairing_hint(stage, kind), expected);
        }
        assert_eq!(pairing_hint(None, Other), "登録できませんでした。相手の画面を確認し、期限切れなら新しく開いてやり直してください。");
        assert_eq!(
            pairing_hint(None, TimedOut),
            "相手の端末に接続できません。登録画面・ネットワーク・IPを確認してください。"
        );
        assert_eq!(
            pairing_hint(None, PermissionDenied),
            "相手の端末で許可されませんでした。もう一度やり直してください。"
        );
    }

    // ---- 承認方式(6桁を打たず、両方の画面の確認番号を見比べる) ----
    fn approval_client(addr: SocketAddr) -> JoinHandle<io::Result<Pending>> {
        thread::spawn(move || request_approval(addr, "Test PC", Arc::new(AtomicBool::new(false))))
    }
    fn next_approval(i: &Invitation) -> Approval {
        match i.events.recv_timeout(Duration::from_secs(5)).unwrap() {
            Event::Approval(a) => a,
            other => panic!("expected approval, got {other:?}"),
        }
    }

    #[test]
    fn approval_needs_both_sides_and_shows_the_same_number() {
        let (i, addr, registry) = invitation(Duration::from_secs(30));
        let client = approval_client(addr);
        let approval = next_approval(&i);
        assert_eq!(approval.name, "Test PC");
        let pending = client.join().unwrap().unwrap();
        assert_eq!(pending.sas, approval.sas, "両方の画面に同じ確認番号が出る");
        assert_eq!(pending.sas.len(), 4);
        assert!(!pending.server_name.is_empty());
        // Mac が許可し、依頼側も確認して初めて長期キーが渡る
        approval.approve();
        let saved = Arc::new(Mutex::new(None));
        let sink = saved.clone();
        let got = pending
            .confirm(false, move |key, _| {
                *sink.lock().unwrap() = Some(key.to_string());
                Ok(())
            })
            .unwrap();
        // 承認方式でも渡るのは台帳に載った導出トークン(master ではない)
        let tokens = registry.device_tokens();
        assert_eq!(tokens.len(), 1);
        assert_eq!(got, tokens[0].1);
        assert_eq!(saved.lock().unwrap().as_deref(), Some(tokens[0].1.as_str()));
        assert!(matches!(
            i.events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::Registered(_)
        ));
    }

    #[test]
    fn denied_approval_never_transfers_a_credential() {
        let (i, addr, _token) = invitation(Duration::from_secs(30));
        let client = approval_client(addr);
        let approval = next_approval(&i);
        let pending = client.join().unwrap().unwrap();
        approval.deny();
        let saved = Arc::new(AtomicBool::new(false));
        let flag = saved.clone();
        let result = pending.confirm(false, move |_, _| {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        });
        let error = result.unwrap_err();
        assert_eq!(stage_of(&error), Some(Stage::Approval));
        assert!(!saved.load(Ordering::SeqCst), "拒否されたら何も保存しない");
        assert_eq!(
            i.events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::AttemptFailed(2)
        );
    }

    #[test]
    fn dropping_the_pending_request_cancels_it() {
        let (i, addr, _token) = invitation(Duration::from_secs(30));
        let client = approval_client(addr);
        let approval = next_approval(&i);
        drop(client.join().unwrap().unwrap()); // 依頼側が確認せずにやめた
                                               // 切断を検知して、Mac の確認画面を取り下げる
        assert_eq!(
            i.events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::Withdrawn
        );
        approval.approve(); // 遅れて許可しても、相手がいないので何も起きない
        assert_eq!(
            i.events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::AttemptFailed(2)
        );
    }

    #[test]
    fn approval_attempts_are_limited_like_the_code() {
        let (i, addr, _token) = invitation(Duration::from_secs(30));
        for left in [2usize, 1] {
            let client = approval_client(addr);
            next_approval(&i).deny();
            drop(client.join().unwrap().unwrap());
            assert_eq!(
                i.events.recv_timeout(Duration::from_secs(5)).unwrap(),
                Event::AttemptFailed(left)
            );
        }
        let client = approval_client(addr);
        next_approval(&i).deny();
        drop(client.join().unwrap().unwrap());
        assert_eq!(
            i.events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::Locked
        );
    }

    #[test]
    fn a_key_that_does_not_match_the_commitment_is_rejected_before_any_prompt() {
        let (i, addr, _token) = invitation(Duration::from_secs(30));
        let cancelled = AtomicBool::new(false);
        let s = TcpStream::connect(addr).unwrap();
        let mut wire = Wire::new(s, &cancelled, Instant::now() + Duration::from_secs(10)).unwrap();
        let id = wire.receive().unwrap();
        // 鍵Aで約束しておきながら、別の鍵を明かす(確認番号を合わせるための細工)
        let honest = public_of(&random32().unwrap());
        let other = public_of(&random32().unwrap());
        let nonce = [7u8; 16];
        let mut m1 = Vec::from(SAS_MARK);
        m1.extend_from_slice(&commitment(&honest, &nonce));
        m1.extend_from_slice(b"Attacker");
        wire.send(&m1).unwrap();
        let _m2 = wire.receive().unwrap();
        let mut m3 = Vec::new();
        m3.extend_from_slice(&other);
        m3.extend_from_slice(&nonce);
        wire.send(&m3).unwrap();
        let _ = id;
        // 利用者への確認は出ず、失敗として数えられる
        assert_eq!(
            i.events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::AttemptFailed(2)
        );
    }

    #[test]
    fn confirmation_number_binds_both_keys_and_low_order_points_are_refused() {
        let (ka, kb) = (random32().unwrap(), random32().unwrap());
        let (pa, pb) = (public_of(&ka), public_of(&kb));
        let (na, nb) = ([1u8; 16], [2u8; 16]);
        let sa = shared_secret(&ka, &pb).unwrap();
        let sb = shared_secret(&kb, &pa).unwrap();
        assert_eq!(sa, sb, "DH は両側で同じ値になる");
        let one = sas_and_key(b"id", (&pa, &na), (&pb, &nb), &sa);
        let two = sas_and_key(b"id", (&pa, &na), (&pb, &nb), &sb);
        assert_eq!(one, two, "両側は同じ確認番号と鍵を得る");
        // 片側だけ違う鍵(割り込み)なら、鍵は必ず変わる
        let mitm = public_of(&random32().unwrap());
        assert_ne!(sas_and_key(b"id", (&pa, &na), (&mitm, &nb), &sa).1, one.1);
        assert!(shared_secret(&ka, &[0u8; 32]).is_err(), "全ゼロの点は拒否");
    }

    #[test]
    fn a_silent_requester_cannot_hold_the_listener_for_the_approval_window() {
        let (i, addr, _token) = invitation(Duration::from_secs(60));
        let cancelled = AtomicBool::new(false);
        let s = TcpStream::connect(addr).unwrap();
        let mut wire = Wire::new(s, &cancelled, Instant::now() + Duration::from_secs(30)).unwrap();
        let _id = wire.receive().unwrap();
        let mut m1 = Vec::from(SAS_MARK);
        m1.extend_from_slice(&commitment(&public_of(&random32().unwrap()), &[1u8; 16]));
        m1.extend_from_slice(b"Slow");
        wire.send(&m1).unwrap();
        let _m2 = wire.receive().unwrap();
        // 開示(msg3)を送らず黙る。承認待ちの長い期限ではなく、通常の短い期限(8秒)で切られる
        let started = Instant::now();
        let event = i.events.recv_timeout(Duration::from_secs(20)).unwrap();
        assert_eq!(event, Event::AttemptFailed(2));
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "待ち受けを長く塞がない"
        );
    }

    #[test]
    fn number_choices_hide_the_real_number_among_four_distinct_options() {
        let mut positions = std::collections::HashSet::new();
        for _ in 0..60 {
            let list = number_choices("4821").unwrap();
            assert_eq!(list.len(), 4);
            assert!(list
                .iter()
                .all(|n| n.len() == 4 && n.bytes().all(|b| b.is_ascii_digit())));
            let unique: std::collections::HashSet<_> = list.iter().collect();
            assert_eq!(unique.len(), 4, "候補は重ならない");
            positions.insert(list.iter().position(|n| n == "4821").unwrap());
        }
        assert!(positions.len() > 1, "本物の番号の位置は毎回変わる");
    }
}
