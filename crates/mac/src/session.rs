use crate::*;
use knit_common::proto::{compatible, decode, safe_peer_name, VERSION};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};

// ---------- 接続セッション(サーバ/クライアント両モード共通) ----------

/// 1行の長さ上限(画像base64 5MB 上限に対し余裕を持たせる。
/// 未認証helloを含む巨大行によるメモリ消費(DoS)対策)
const MAX_LINE: u64 = 8 * 1024 * 1024;

/// RTT 悪化の継続監視状態: (80ms 超が始まった時刻[単調 ms]、0=未発生,
/// 最後に案内通知を出した時刻)
static RTT_DEGRADE: std::sync::Mutex<(u64, u64)> = std::sync::Mutex::new((0, 0));

/// [rtt] ログ行を最後に出した時刻(単調 ms・0=未発生)。pong は毎秒来るため、
/// 80ms 超が続く間の毎秒出力は常駐運用のログ成長の主力になる。劣化通知
/// (rtt_degraded_check)と同じ 10 分スロットルに載せる
static RTT_LOG_LAST_MS: AtomicU64 = AtomicU64::new(0);

/// RTT 悪化の継続判定( pong 受信ごとに呼ぶ純関数。単体テストで境界を守る)。
/// 80ms 超が 10 秒以上続き、前回の案内から 10 分以上空いていれば案内する。
/// 戻り値は (案内するか, 更新後の状態)。rtt が閾値未満なら継続をリセットする
pub(crate) fn rtt_degraded_check(state: (u64, u64), rtt: u64, now: u64) -> (bool, (u64, u64)) {
    const THRESH_MS: u64 = 80;
    const SUSTAIN_MS: u64 = 10_000;
    const THROTTLE_MS: u64 = 600_000;
    let (over_since, last_notify) = state;
    if rtt < THRESH_MS {
        return (false, (0, last_notify));
    }
    // 初回の超過で始まった時刻を覚え、以降はそれを維持する
    let since = if over_since == 0 { now } else { over_since };
    // last_notify=0 は「一度も案内していない」なのでスロットルには掛からない
    let throttle_ok = last_notify == 0 || now.saturating_sub(last_notify) >= THROTTLE_MS;
    if now.saturating_sub(since) >= SUSTAIN_MS && throttle_ok {
        return (true, (since, now));
    }
    (false, (since, last_notify))
}

/// [rtt] ログ行の出力判定(pong 受信ごとに呼ぶ純関数。単体テストで境界を守る)。
/// rtt_degraded_check と同じ閾値・同じ 10 分スロットルで、RTT が 80ms 超の間
/// ログは 10 分に 1 回だけ出す。戻り値は (出力するか, 更新後の last 時刻)
pub(crate) fn rtt_log_check(last: u64, rtt: u64, now: u64) -> (bool, u64) {
    const THRESH_MS: u64 = 80;
    const THROTTLE_MS: u64 = 600_000;
    if rtt < THRESH_MS {
        return (false, last);
    }
    // last=0 は「一度も出力していない」なのでスロットルには掛からない
    if last == 0 || now.saturating_sub(last) >= THROTTLE_MS {
        return (true, now);
    }
    (false, last)
}

/// 受信コピーのクリップボード書き込みに失敗したことの案内ラッチ。
/// 失敗が続く間は 1 回だけ出し、次に成功したら戻す(別の失敗ではまた出す)
static CLIP_WRITE_FAIL_NOTIFIED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 相手から届いたコピーを書き込んだ結果の扱い(純関数。単体テストで守る)。
///
/// 書き込みに失敗したのに同期済みの印(LAST_SYNC_COUNT)を進めると、その
/// コピーは以後の同期で「変更なし」とみなされて二度と再送されず、中身が
/// 消えたまま成功として扱われる。失敗時は印を進めず、履歴には積み
/// (履歴から貼り直せる)、案内は失敗が続く間 1 回だけ出す
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ClipWritePlan {
    /// LAST_SYNC_COUNT を今の changeCount へ進めるか
    advance_sync: bool,
    /// 利用者へ案内を出すか
    notify: bool,
    /// 案内済みラッチの次の値
    notified: bool,
}

fn clip_write_plan(written: bool, already_notified: bool) -> ClipWritePlan {
    if written {
        // 成功したら同期済みの印を進め、次の失敗ではまた案内できるようにする
        ClipWritePlan {
            advance_sync: true,
            notify: false,
            notified: false,
        }
    } else {
        ClipWritePlan {
            advance_sync: false,
            notify: !already_notified,
            notified: true,
        }
    }
}

/// 認証済み接続の受信ループ(Return / Pong / Clip / Bye)。
/// 戻り値は true=相手の Bye による正常終了、false=切断・読み取りエラー
pub(crate) fn session_receive_loop(reader: &mut std::io::BufReader<secure::Reader>, my_id: &str, generation: u64) -> bool {
    use std::io::{BufRead, Read};
    let mut line = String::new();
    loop {
        line.clear();
        // take(MAX_LINE+1) で読み込み自体を打ち切る(改行なしの巨大行で
        // read_line が際限なくメモリを確保するのを防ぐ。hello 読み取りと
        // Windows 側と同じ規則: 打ち切られた行は長さ MAX_LINE 超として切る)
        match (&mut *reader).take(MAX_LINE + 1).read_line(&mut line) {
            Ok(0) => break,
            // 切断理由(EOF 以外)を残す: pong 途絶の張替えか read エラーかの区別が
            // 「なぜ切れたか」の追跡に必要。不正行(decode 失敗)は既存どおり無視
            Err(e) => {
                eprintln!("[conn] read error: {e}(kind={:?})", e.kind());
                break;
            }
            Ok(_) if line.len() as u64 > MAX_LINE => {
                eprintln!("[conn] line too large. dropping connection");
                break;
            }
            Ok(_) => {
                if let Some(msg) = decode(&line) {
                    if !my_id.is_empty() && !PEERS.lock().unwrap_or_else(|e|e.into_inner()).iter().any(|p|p.id==my_id && p.gen==generation) {
                        continue;
                    }
                    if !is_active_peer(my_id, generation) && !matches!(msg, Msg::Bye | Msg::TabletInfo { .. } | Msg::Screen { .. } | Msg::Ping { .. }) {
                        continue;
                    }
                    match msg {
                        // 返信はアクティブな相手へ出るため、それ以外の相手からは受けない
                        // (相手側は押下の解放・時間切れで自ら取り消す)
                        Msg::DragOffer {
                            id,
                            count,
                            total,
                            position,
                        } if is_active_peer(my_id, generation) => {
                            incoming_drag::offer(id, count, total, position)
                        }
                        Msg::DragCommit { id } => incoming_drag::commit(id),
                        // 遅延提供(版 17)の受理。**自分発の掴みドラッグ**にだけ掛ける
                        // (相手発のIDは Win→Mac のドラッグなので incoming_drag が扱う)
                        Msg::DragAccept { id } if id >> 63 == 1 => {
                            crate::files::note_lazy_accepted(id)
                        }
                        // 相手がドロップを受け取ったか(W4)。自分発の掴みドラッグのみ
                        Msg::DragDone { id, copied } if id >> 63 == 1 => {
                            crate::files::note_drag_done(id, copied)
                        }
                        // 相手が自発的に止めた場合と、こちらの送信中ドラッグの中止要求
                        Msg::DragCancel { id } => {
                            incoming_drag::cancel(id);
                            // 中止要求は自発信の転送(Mac 生成 id=最上位ビット1)にだけ掛ける。
                            // 相手発信の id を request すると、消費する送信スレッドが
                            // 存在せず中止要求が一覧に溜まり続ける
                            if id >> 63 == 1 {
                                knit_common::xfer::request(id);
                            }
                        }
                        Msg::AppsReply { apps } => {
                            // 越境 App Handoff の照合用: Windows 側のアプリ候補を保持する
                            *WIN_APPS.lock().unwrap_or_else(|e| e.into_inner()) = apps.clone();
                            eprintln!("[handoff] Windows アプリ {} 件を受信", apps.len());
                        }
                        Msg::Role { host } => {
                            // 適用済みを相手へ知らせてから接続の再構成へ移る。
                            // 相手はこの確認を待って切り替える(版 15 以降。
                            // 旧側は無視するため、旧側相手では従来どおり時間頼み)
                            let _ = send_msg_reported(&Msg::RoleAck);
                            std::thread::spawn(move || gui::apply_peer_role(host));
                        }
                        Msg::RoleAck => {
                            // 相手の役割切替適用が済んだ。切り替えを待っていた
                            // GUI へ知らせる
                            gui::note_role_ack();
                        }
                        Msg::XferAck {
                            accepted,
                            rejected,
                            scope,
                        } => {
                            // 送信したファイルの受理結果(版 15 以降の相手が返す)。
                            // 送信スレッドの通知分岐に使う
                            note_xfer_ack(accepted, rejected, scope);
                        }
                        // 版 18: 相手(送信側)からの再開位置の問い合わせに、
                        // 保持している部分ファイルから応答する。先頭ハッシュの
                        // 計算は部分が大きいほど時間がかかるため、本線ループ
                        // (入力の復帰・clipboard の受信)を止めないよう別スレッドで。
                        // 応答はトークンで対応付けるため順序は問わない
                        Msg::XferResumeQuery { token, items } => {
                            std::thread::spawn(move || {
                                let dir = crate::desktop_settings::receive_dir();
                                let items = knit_common::bulk::resume_positions(&dir, &items);
                                send_msg(&Msg::XferResumeState { token, items });
                            });
                        }
                        Msg::XferResumeState { token, items } => {
                            knit_common::bulk::note_resume_state(token, items);
                        }
                        Msg::PrefsGet => {
                            send_msg(&Msg::Prefs { json: gui::prefs_snapshot_json() });
                        }
                        Msg::PrefsSet { json } => {
                            gui::apply_remote_prefs(&json);
                            send_cfg();
                            send_msg(&Msg::Prefs { json: gui::prefs_snapshot_json() });
                        }
                        Msg::Return { ny } => {
                            if HOTKEY_ONLY.load(Ordering::Relaxed) {
                                // hotkey モードでは Windows 側の左端到達を無視し、
                                // F13 で戻すまで Windows のまま(ロック状態)
                                continue;
                            }
                            // abs-left 復帰後に遅延到着した Return で二重に leave
                            // され再ワープされるのを防ぐ(既に Mac の場合は無視)
                            if !WIN_MODE.load(Ordering::Relaxed) {
                                continue;
                            }
                            // carry 0: Windows 側が端に到達したと知らせに来る経路は、
                            // 押し抜いた距離を測れない(測るのは Mac 側の abs 経路だけ)
                            if crate::tap::return_from_peer(ny, 0.0) {
                                eprintln!("[mode] MAC (return)");
                            }
                        }
                        Msg::Clip { text, ts } => {
                            if !CLIP_SHARE.load(Ordering::Relaxed) || !knit_common::share::allow_clip() {
                                continue;
                            }
                            if text.len() > CLIP_MAX_BYTES {
                                // 巨大コピーの連投で通知が洪水にならないよう 60 秒に間引く
                                static BIG_CLIP_NOTIFY_MS: AtomicU64 = AtomicU64::new(0);
                                let now = now_ms();
                                if now
                                    .saturating_sub(BIG_CLIP_NOTIFY_MS.swap(now, Ordering::Relaxed))
                                    >= 60_000
                                {
                                    crate::notify_as(
                                        crate::Notice::Clipboard,
                                        "Knit",
                                        &knit_common::history::too_large_clip_message(&text),
                                    );
                                }
                                continue;
                            }
                            {
                                let mut clip_state = knit_common::clipclock::device_state().lock().unwrap_or_else(|e| e.into_inner());
                                let pt = knit_common::clipclock::wall_ms();
                                let count = with_pool(clipboard_change_count);
                                if knit_common::clipclock::has_pending_local_copy(count, LAST_SYNC_COUNT.load(Ordering::Relaxed)) {
                                    clip_state.local_copy(pt);
                                }
                                if !clip_state.receive(ts, pt) {
                                    eprintln!("[clip] 古いコピーのため適用しません");
                                    continue;
                                }
                                // Windows の CRLF は Mac 向けに LF へ正規化
                                let text = if text.contains("\r\n") {
                                    text.replace("\r\n", "\n")
                                } else {
                                    text
                                };
                                // 書き込みの成否を見てから「同期済み」を決める。
                                // 失敗しても履歴には積む(履歴から貼り直せる)
                                let written = with_pool(|| unsafe { mac_set_clipboard(&text) });
                                history_push(&text, &history_device_for_peer(my_id));
                                let plan = clip_write_plan(
                                    written,
                                    CLIP_WRITE_FAIL_NOTIFIED.load(Ordering::Relaxed),
                                );
                                CLIP_WRITE_FAIL_NOTIFIED.store(plan.notified, Ordering::Relaxed);
                                if plan.advance_sync {
                                    // エコー抑制: この本文は相手から来た物なので、
                                    // ローカルのコピーとして履歴へ二重に積まない
                                    *LAST_RECV_CLIP.lock().unwrap_or_else(|e| e.into_inner()) =
                                        Some(text.clone());
                                    LAST_SYNC_COUNT
                                        .store(clipboard_change_count(), Ordering::Relaxed);
                                    eprintln!("[clip] win->mac {} bytes", text.len());
                                } else {
                                    // 本文は出さない(ログ・通知へコピーの中身を残さない)
                                    eprintln!(
                                        "[clip] win->mac のクリップボード書き込みに失敗({} bytes)",
                                        text.len()
                                    );
                                    if plan.notify {
                                        crate::notify_as(
                                            crate::Notice::Clipboard,
                                            "Knit",
                                            "コピーを Mac のクリップボードに反映できませんでした(クリップボードが他アプリで使用中)。もう一度コピーするか、履歴から貼り付けてください",
                                        );
                                    }
                                }
                            }
                        }
                        Msg::Pong { ts } => {
                            // アクティブな相手の pong だけ生存時刻・RTT に反映する
                            // (非アクティブ peers への keepalive 応答で上書めないように)
                            if is_active_peer(my_id, generation) {
                                let now = now_ms();
                                LAST_PONG_MS.store(now, Ordering::Relaxed);
                                // ping/pong の往復時間を RTT として保持し、Windows 側の
                                // ステータス窓表示にも回す(接続品質の見える化)
                                let rtt = now.saturating_sub(ts).min(60_000);
                                RTT_MS.store(rtt, Ordering::Relaxed);
                                note_rtt(rtt);
                                // [rtt] 行は 80ms 超の間も 10 分に 1 回まで
                                //(劣化通知と同じスロットル。毎秒出すと常駐運用の
                                // ログが際限なく増えるため)
                                let log_last = RTT_LOG_LAST_MS.load(Ordering::Relaxed);
                                let (log_rtt, log_next) = rtt_log_check(log_last, rtt, now);
                                RTT_LOG_LAST_MS.store(log_next, Ordering::Relaxed);
                                if log_rtt {
                                    eprintln!("[rtt] {rtt}ms(相手 {my_id}。カクつきが Wi-Fi の遅れによるかの確認用)");
                                }
                                // RTT 悪化が続いたら一度だけ有線直結を案内する
                                // ([rtt] ログだけでは気づけないため。 pong は毎秒来るが
                                // スロットルで 10 分に 1 回まで)
                                let mut degrade = RTT_DEGRADE.lock().unwrap_or_else(|e| e.into_inner());
                                let (guide, next) = rtt_degraded_check(*degrade, rtt, now);
                                *degrade = next;
                                drop(degrade);
                                if guide {
                                    crate::notify_as(
                                        crate::Notice::Connection,
                                        "Knit",
                                        "遅延が続いています(80ms超)。Wi-Fiの場合は有線直結を検討してください。経路は設定「接続」で確認できます",
                                    );
                                }
                                send_msg(&Msg::Stat { rtt });
                            }
                        }
                        Msg::Ping { ts } => {
                            // アクティブなら既定の送信経路。非アクティブな相手からの
                            // keepalive には、そのセッション自身の writer へ直接返す
                            if is_active_peer(my_id, generation) {
                                send_msg(&Msg::Pong { ts });
                            } else {
                                use std::io::Write as _;
                                // writer を取り出してからロックを解放し、
                                // タイムアウト付き書込みの間に PEERS を掴まない
                                let mut taken = {
                                    let mut peers = PEERS.lock().unwrap_or_else(|e| e.into_inner());
                                    peers
                                        .iter_mut()
                                        .find(|p| p.id == my_id && p.gen == generation)
                                        .and_then(|p| p.writer.take())
                                };
                                if let Some(w) = taken.as_mut() {
                                    let wire = encode(&Msg::Pong { ts });
                                    let ok = w.write_all(wire.as_bytes())
                                        .and_then(|_| w.flush())
                                        .is_ok();
                                    let mut peers =
                                        PEERS.lock().unwrap_or_else(|e| e.into_inner());
                                    if let Some(p) = peers
                                        .iter_mut()
                                        .find(|p| p.id == my_id && p.gen == generation)
                                    {
                                        if ok {
                                            p.writer = taken;
                                        }
                                    }
                                }
                            }
                        }
                        Msg::Rel { on } => {
                            if GAME_REL.swap(on, Ordering::Relaxed) != on {
                                eprintln!(
                                    "[game] ゲームモード -> {}",
                                    if on {
                                        "ON(相対移動)"
                                    } else {
                                        "OFF(絶対位置)"
                                    }
                                );
                            }
                        }
                        Msg::TabletInfo { width_mm, height_mm, control, keyboard, japanese }
                            if my_id.starts_with("android-app-") => {
                            if [width_mm,height_mm].iter().all(|n| n.is_finite() && (30.0..=1500.0).contains(n)) {
                                android::display::remember(my_id, Some(android::display::PhysicalSize {width_mm,height_mm}));
                            }
                            android::app::remember(my_id, control, keyboard, japanese);
                            // 「接続したら操作対象に自動で切り替える」: タブレットの Knit アプリが
                            // 明示的に接続してきた=操作してほしい合図として扱う(製品方針の
                            // 「黙って操作しない」は「近くにいるだけで操作」を禁じる趣旨で、
                            // アプリの「接続を開始」は明示的な同意)。Windows 操作中は奪わない
                            if !is_active_peer(my_id, generation) && !WIN_MODE.load(Ordering::Relaxed) {
                                activate_peer_by_id(my_id, "タブレット接続");
                            }
                            if !control && is_active_peer(my_id, generation) && WIN_MODE.load(Ordering::Relaxed) {
                                leave_win_mode_cursor_unlock(None);
                            }
                        }
                        Msg::Screen { w, h } if (1..=32768).contains(&w) && (1..=32768).contains(&h) => {
                            {
                                let mut peers = PEERS.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(peer) = peers.iter_mut().find(|p| p.id==my_id && p.gen==generation) {
                                    peer.screen=(w as f64,h as f64);
                                    if peer.id.starts_with("android-app-") { peer.monitors=vec![knit_common::proto::Monitor {x:0,y:0,w,h,name:String::new()}]; }
                                }
                            }
                            if !is_active_peer(my_id,generation) { continue; }
                            // WIN_SCREEN と WIN_CUR はこの順で保持する(他箇所は
                            // 同時保持しないため順序固定でデッドロックなし)
                            let mut wc = WIN_CUR.lock().unwrap_or_else(|e| e.into_inner());
                            let mut ws = WIN_SCREEN.lock().unwrap_or_else(|e| e.into_inner());
                            let old = *ws;
                            *ws = (w as f64, h as f64);
                            *wc = rescale_win_cur(*wc, old, *ws);
                            eprintln!("[info] win screen changed {w}x{h}");
                        }
                        Msg::Lock => {
                            // Windows 側でロックされた(Win+L 等)。既定で Mac も連動して
                            // ロックする(KNIT_LOCK_SYNC=0 で無効)
                            if crate::LOCK_SYNC.load(Ordering::Relaxed) {
                                eprintln!("[lock] Windows がロックされたため Mac もロックします");
                                crate::lock_this_mac();
                            }
                        }
                        Msg::Bye => return true,
                        _ => {}
                    }
                }
            }
        }
    }
    // Bye 以外(EOF・読み取りエラー・行長超過)での終了
    false
}

/// セッション終了の共通後処理(スロット解除・WIN 中なら正規 leave)。
pub(crate) fn on_disconnect() {
    incoming_drag::reset();
    {
        let mut guard = STREAM_SLOT
            .get()
            .unwrap()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = None;
        OUTBOUND_GENERATION.fetch_add(1, Ordering::SeqCst);
    }
    CONNECTED.store(false, Ordering::Relaxed);
    DISCONNECTED_SINCE_MS
        .compare_exchange(0, now_ms(), Ordering::Relaxed, Ordering::Relaxed)
        .ok();
    // 旧セッションの RTT が再接続直後に「前の接続の値」として表示されるのを防ぐ
    RTT_MS.store(0, Ordering::Relaxed);
    note_rtt(0);
    TS_PATH.store(0, Ordering::Relaxed);
    *PEER_NAME.lock().unwrap_or_else(|e| e.into_inner()) = String::new();
    *PEER_IP.lock().unwrap_or_else(|e| e.into_inner()) = None;
    // 旧接続先のアプリ列挙キャッシュを消す: 空でない限り次の接続先の列挙を
    // 取得しに行かない構造のため、残すと別の端末へ再接続した後に handoff の
    // 照合が永久に旧端末のパスで行われる
    WIN_APPS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    // 接続スコープの状態を戻す: 相手の版(次に繋がる端末は別の版もあり得る)と
    // ゲームモード相対移動(次の相手は全画面ゲーム中とは限らない)
    PEER_VERSION.store(0, Ordering::Relaxed);
    if GAME_REL.swap(false, Ordering::Relaxed) {
        eprintln!("[game] 切断のため相対移動を解除しました");
    }
    // WIN モード中の切断は正規の leave 経由で復帰させる(カーソル表示・
    // EDGE_GUARD・CUR_POS 整合を自己修復スレッドの「たまたま」に任せない)。
    // BULK_LINK.clear() より先に行う: 転送中に bulk の書き込みが詰まっていると
    // clear が長く止まり得るため、ユーザー操作の復帰と切断通知を後回しにしない
    if WIN_MODE.swap(false, Ordering::Relaxed) {
        eprintln!("[return] -> mac (disconnect)");
        leave_win_mode_cursor_unlock(None);
    }
    eprintln!("[conn] lost. waiting for reconnect...");
    eprintln!("[conn-metric] lost unix_ms={}", crate::state::wall_ms());
    BULK_LINK.clear();
}

/// 待受モード(既定): Windows からの接続を受け入れる
/// (本環境では Mac 発コネクションが不通なため、Windows 発に限定した設計)
/// 進行中のハンドシェイク数(黙る相手の接続で待ちが積み上がらないよう上限を設ける)
static HANDSHAKE_PENDING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// ハンドシェイク+hello 検証までを1接続ぶんだけ行う。accept ループは別スレッド+
/// 絶対期限(15秒)でこの関数を待つため、接続だけして黙る相手が待ち受けを塞がない
#[allow(clippy::type_complexity)]
fn handshake_and_hello(
    stream: TcpStream,
    token: &str,
    peer: std::net::SocketAddr,
) -> Result<
    (
        std::io::BufReader<secure::Reader>,
        secure::Writer,
        String,
        String,
        Vec<knit_common::proto::Monitor>,
        f64,
        f64,
        u32,
        knit_common::secure::Who,
    ),
    String,
> {
    use std::io::{BufRead, Read};
    stream.set_nodelay(true).ok();
    stream.set_read_timeout(Some(Duration::from_secs(12))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
    // 待受の鍵束。台帳があれば最新の状態(登録・失効の即時反映)、無ければ
    // 従来どおり単一トークン(テスト・台帳を開けなかった場合)
    let keys = match crate::registry() {
        Some(r) => r.accept_keys(),
        None => Ok(secure::ServerKeys::single(token)),
    };
    let (r, hw, who) = keys
        .and_then(|k| secure::accept_as(stream, &k, b"knit-main"))
        .map_err(|e| format!("暗号化ハンドシェイク失敗 ({peer}): {e}(トークン不一致の可能性)"))?;
    let mut reader = std::io::BufReader::new(r);
    let mut line = String::new();
    match (&mut reader).take(MAX_LINE + 1).read_line(&mut line) {
        Ok(0) | Err(_) => return Err("closed before hello".into()),
        Ok(_) if line.len() as u64 > MAX_LINE => return Err("hello too large. dropped".into()),
        Ok(_) => {}
    }
    match decode(&line) {
        Some(Msg::Hello {
            ver,
            w,
            h,
            name,
            id,
            monitors,
            ..
        }) if compatible(ver) => {
            // ここではグローバルの PEER_VERSION を書かない: 待機中の端末を含む
            // 全ハンドシェイクで上書きすると、後から繋がった旧端末がアクティブ
            // 端末の機能判定を壊す。版は PeerEntry へ格納し、アクティブ化時に
            // PEER_VERSION へ反映する
            // 表示名は制御文字・Bidi オーバーライドを除去してから載せる
            let disp = {
                let n = safe_peer_name(name.trim());
                if n.is_empty() {
                    "端末".to_string()
                } else {
                    n
                }
            };
            // 端末 id は再接続の紐付けに使う。旧版(版 12 以前)は空=IP 由来の代替
            let dev = if id.is_empty() {
                format!("legacy-{}", peer.ip())
            } else {
                id
            };
            // monitors と w/h は Screen の受信ガードと同じ値域へ丸める
            //(そのまま GUI のレイアウトへ入るため。外れた Monitor は除外)
            Ok((
                reader,
                hw,
                disp,
                dev,
                knit_common::proto::sanitize_monitors(&monitors),
                w.clamp(1, 32768) as f64,
                h.clamp(1, 32768) as f64,
                ver,
                who,
            ))
        }
        _ => Err("invalid hello".into()),
    }
}

/// 本線待受の bind 再試行の待ち時間(純粋関数・単体テスト対象)。
/// 役割切替の直後は旧待受スレッドの listener がまだ生きていて AddressInUse に
/// なることがあるため、数回だけ再試行する(それでも失敗すれば従来どおり致命的)。
/// None=もう再試行しない
pub(crate) fn server_bind_retry_wait(attempt: u32) -> Option<Duration> {
    const MAX_BIND_RETRIES: u32 = 10;
    if attempt >= MAX_BIND_RETRIES {
        return None;
    }
    Some(Duration::from_millis(300))
}

pub(crate) fn server_thread(
    generation: usize,
    port: u16,
    token: String,
    screen_w: f64,
    screen_h: f64,
) {
    // 待受アドレス: 既定は全インターフェース(LAN 直を受け入れる)。
    // 防御は is_allowed(接続元絞り)+ Noise ハンドシェイクが担う。
    // 役割切替直後の旧 listener 残存に備え、bind は短い間隔で数回だけ再試行する
    let bind_ip = envutil::get("KNIT_BIND").unwrap_or_else(|| "0.0.0.0".to_string());
    let listener = {
        let mut attempt: u32 = 0;
        loop {
            match std::net::TcpListener::bind((bind_ip.as_str(), port)) {
                Ok(l) => break l,
                Err(e) => {
                    match server_bind_retry_wait(attempt) {
                        Some(wait) => {
                            // 切替直後の占有(旧 listener の解放待ち)は通常 1 回で空く
                            if attempt == 0 {
                                eprintln!(
                                    "[conn] listen {bind_ip}:{port} が一時的に失敗: {e}(再試行します)"
                                );
                            }
                            attempt += 1;
                            std::thread::sleep(wait);
                        }
                        None => {
                            eprintln!("[fatal] listen {bind_ip}:{port} failed: {e}");
                            // ポート占有での起動失敗を通知センターへも出す(exit すると
                            // ログしか残らないため)。通知は非同期発火のため、表示される
                            // 時間だけ待つ(request_quit_for_update と同じ待ち方)
                            crate::notify(
                                "Knit",
                                &format!(
                                    "ポート {port} が他のアプリに使用中のためKnitを起動できません。他のKnit(旧 Tsunagu 等)が動いていないか確認してください"
                                ),
                            );
                            std::thread::sleep(Duration::from_millis(1500));
                            std::process::exit(1);
                        }
                    }
                }
            }
        }
    };
    eprintln!("[info] server mode. listening on {bind_ip}:{port}");
    // accept をブロッキングのままにすると世代チェックが次の接続まで効かない
    // ため、nonblocking でポーリングする(成功した stream は blocking へ戻す)。
    // 世代が変わったら listener ごと drop してポートを空ける(新旧の待受競合を防ぐ)
    listener.set_nonblocking(true).ok();
    let mut accept_errs: u32 = 0;
    // 認証に失敗し続ける接続の連打を鈍らせる(正規の接続が成功すれば即回復)
    let mut throttle = secure::FailThrottle::new();
    // 非アクティブピアへの生存確認(複数台保持のために一度だけ起こす)
    keepalive_inactive_peers();
    loop {
        if crate::role_generation_stale(generation) {
            eprintln!("[conn] 待受を終了しました(役割の切り替え・世代 {generation})");
            return;
        }
        let (stream, peer) = match listener.accept() {
            Ok(x) => {
                accept_errs = 0;
                // nonblocking listener から取った stream は nonblocking のまま来る
                x.0.set_nonblocking(false).ok();
                knit_common::net::tune_tcp(&x.0);
                x
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                // 誰も来ていない(1 周回)。世代チェックへ戻る
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            Err(e) => {
                // fd 枯渇等で失敗が続くと 500ms 毎の洪水になるため、最初と
                // その後 20 回毎(≒10 秒)だけ出す
                accept_errs += 1;
                if accept_errs == 1 || accept_errs.is_multiple_of(20) {
                    eprintln!("[conn] accept error: {e}(連続 {accept_errs} 回目)");
                }
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        if !crate::power::should_connect() {
            crate::power::log_rejected();
            drop(stream);
            continue;
        }
        eprintln!("[conn] accepted from {peer}");
        // 接続元の制限(既定は LAN・有線直結のみ。Tailscale は KNIT_ALLOW_TS=1、
        // インターネット側は KNIT_ALLOW_ANY=1 で許可)。認証は暗号化ハンドシェイクで行う
        if !knit_common::net::is_allowed(peer.ip()) {
            eprintln!(
                "[conn] rejected: {peer} は許可範囲外です(Tailscale は KNIT_ALLOW_TS=1、他ネットワークは KNIT_ALLOW_ANY=1 で許可)"
            );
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
            let token = token.clone();
            let peer2 = peer;
            std::thread::spawn(move || {
                let out = handshake_and_hello(stream, &token, peer2);
                HANDSHAKE_PENDING.fetch_sub(1, Ordering::Relaxed);
                let _ = hs_tx.send(out);
            });
        }
        let (mut reader, mut w, disp, dev, mons, win_w, win_h, peer_ver, who) = match hs_rx
            .recv_timeout(Duration::from_secs(15))
        {
            Ok(Ok(x)) => x,
            Ok(Err(e)) => {
                eprintln!("[conn] {e}");
                std::thread::sleep(throttle.fail());
                continue;
            }
            Err(_) => {
                eprintln!("[conn] ハンドシェイクが15秒で完了しないため切断({peer})");
                std::thread::sleep(throttle.fail());
                continue;
            }
        };
        if !crate::power::should_connect() {
            crate::power::log_rejected();
            continue;
        }
        throttle.success();
        eprintln!(
            "[conn] established: {disp} (id={dev}) 画面 {}x{} モニター: {}",
            win_w as i32,
            win_h as i32,
            knit_common::proto::Monitor::summary(&mons)
        );
        // セッションはスレッドへ分離し、accept 側は次の接続を待つ(複数台の同時保持)
        std::thread::spawn(move || {
            use std::io::Write as _;
            // hello_ok はこのセッションの writer へ直接返す(アクティブ化前でも届くように)
            let ok = encode(&Msg::HelloOk {
                name: hostname_label(),
                w: screen_w as i32,
                h: screen_h as i32,
                ver: VERSION,
                id: knit_common::proto::device_id(),
                monitors: mac_monitors(),
            });
            if w.write_all(ok.as_bytes()).and_then(|_| w.flush()).is_err() {
                eprintln!("[conn] hello_ok 送信に失敗しました");
                return;
            }
            let my_gen = PEER_GEN.fetch_add(1, Ordering::Relaxed) + 1;
            {
                let _change = PEER_CHANGES.lock().unwrap_or_else(|e| e.into_inner());
                let mut slot = STREAM_SLOT.get().unwrap().lock().unwrap_or_else(|e| e.into_inner());
                if !crate::power::should_connect() {
                    return;
                }
                let mut entries = PEERS.lock().unwrap_or_else(|e| e.into_inner());
                let mut active = ACTIVE_PEER.lock().unwrap_or_else(|e| e.into_inner());
                let previous = *active;
                let first = previous >= entries.len();
                let replacing = entries.get(previous).is_some_and(|p| p.id == dev);
                let taken = entries.iter().map(|p| p.side).collect::<Vec<_>>();
                let (side, edge_monitor) = assign_side_for_new_peer(&dev, &taken);
                // writer の複製を切断用ハンドルとして持つ(貸与中でも切れる)
                let shut = w.shutdown_handle().ok();
                let select = peers::insert(&mut entries, previous, PeerEntry {
                    id: dev.clone(), name: disp.clone(), ip: peer.ip(),
                    screen: (win_w, win_h), monitors: mons, writer: Some(w),
                    gen: my_gen, side, edge_monitor, ver: peer_ver,
                    // 保存済みのエイリアス(表示名)があれば接続時点で載せる
                    alias: tap::saved_peer_alias(&dev),
                    // どの鍵で認証したか(端末別 or 従来の単一トークン)
                    auth: who.clone(),
                    shut,
                });
                if replacing {
                    if let Some(old) = slot.take() { old.shutdown(); }
                    *active = usize::MAX;
                }
                drop(active);
                drop(entries);
                drop(slot);
                if select {
                    activate_peer_id_locked(&dev, if first { "初回接続" } else { "再接続" });
                }
            }
            // 台帳へ接続成功を記録する(last_seen と表示名の更新、宛先別トークンの
            // 紐付け。失効後の試行は accept が弾くため、ここへは届かない)。
            // 保存に失敗しても接続は止めない(表示の新しさだけが遅れる)
            if let knit_common::secure::Who::Device(ref key) = who {
                if let Some(r) = crate::registry() {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    if let Err(e) = r.note_seen(key, &disp, now) {
                        eprintln!("[registry] 接続記録の保存に失敗: {e}");
                    }
                }
            }
            let _ = session_receive_loop(&mut reader, &dev, my_gen);
            let _change = PEER_CHANGES.lock().unwrap_or_else(|e| e.into_inner());
            let departure = {
                let mut slot = STREAM_SLOT.get().unwrap().lock().unwrap_or_else(|e| e.into_inner());
                let mut entries = PEERS.lock().unwrap_or_else(|e| e.into_inner());
                let mut active = ACTIVE_PEER.lock().unwrap_or_else(|e| e.into_inner());
                let departure = peers::detach(&mut entries, &mut active, &dev, my_gen);
                if matches!(departure, peers::Departure::Active { .. }) {
                    if let Some(old) = slot.take() { old.shutdown(); }
                    CONNECTED.store(false, Ordering::Relaxed);
                }
                departure
            };
            // 全端末がいなくなったら配置(peer-sides)を整理して保存する。
            // 1 台の切断ごとに保存すると一時的なネット断で残り端末の設定を消す
            // ため、PEERS が空になった時点だけ(detach が PEERS を触るため
            // ロックの外で呼ぶ。save_peer_sides が内部で PEERS を掴み直す)
            if peers::should_save_sides_after_detach(
                &PEERS.lock().unwrap_or_else(|e| e.into_inner()),
                &departure,
            ) {
                crate::tap::save_peer_sides();
                eprintln!("[conn] 全ての端末がいなくなったため配置設定を整理しました");
            }
            if let peers::Departure::Active { next } = departure {
                // 待機端末へ自動で切り替わる場合は切断通知を出さない(二重になる)
                on_disconnect();
                if let Some(id) = next { activate_peer_id_locked(&id, "自動切替"); }
            }

        });
    }
}

/// hello_ok で受け取った相手の情報(検証済み)。この候補を採用すると決まる
/// までグローバル状態へは書かない(却下した相手の画面サイズ・名前を残さない)
struct PeerHello {
    ver: u32,
    w: i32,
    h: i32,
    name: String,
    /// モニター構成の要約(ログ用)
    monitors: String,
}

/// ハンドシェイク(Noise + hello/hello_ok)まで済んだ候補。ここでの失敗は
/// 「この候補は相手ではない」という却下であり、呼び出し側は同じ周回の
/// 次の候補へ進む。本体セッションは client_session が受け持つ
struct ClientHandshake {
    reader: std::io::BufReader<secure::Reader>,
    writer: secure::Writer,
    peer: PeerHello,
}

/// クライアント役のハンドシェイク段階。成功したら「この候補で本体セッションを
/// 始めてよい」、Err は「この候補は却下」(トークン不一致・別の相手・旧版など)。
/// 無認証の LAN 発見でなりすましが先に返っても、却下して次の候補を試せるよう
/// 本体セッションと分けている
fn client_handshake(
    s: TcpStream,
    token: &str,
    screen_w: f64,
    screen_h: f64,
) -> Result<ClientHandshake, String> {
    use std::io::{BufRead, Read, Write};
    s.set_read_timeout(Some(Duration::from_secs(12))).ok();
    s.set_nodelay(true).ok();
    s.set_write_timeout(Some(Duration::from_secs(5))).ok();
    let (r, mut hw) = secure::connect(s, token, b"knit-main")
        .map_err(|e| format!("暗号化ハンドシェイク失敗: {e}(トークン不一致の可能性)"))?;
    // hello(自画面サイズを相手へ伝える。相手は hello_ok で自画面を返す)
    let hello = encode(&Msg::Hello {
        ver: VERSION,
        name: hostname_label(),
        token: String::new(),
        w: screen_w as i32,
        h: screen_h as i32,
        id: knit_common::proto::device_id(),
        monitors: mac_monitors(),
    });
    hw.write_all(hello.as_bytes())
        .and_then(|_| hw.flush())
        .map_err(|_| "hello send failed".to_string())?;
    // hello_ok を待つ(行長制限付き)
    let mut reader = std::io::BufReader::new(r);
    let mut line = String::new();
    (&mut reader)
        .take(MAX_LINE + 1)
        .read_line(&mut line)
        .map_err(|_| "hello_ok read failed".to_string())?;
    if line.len() as u64 > MAX_LINE {
        return Err("hello_ok too large".into());
    }
    let peer = match decode(&line) {
        Some(Msg::HelloOk {
            w: mw,
            h: mh,
            name,
            ver,
            monitors,
            ..
        }) if (1..=32768).contains(&mw) && (1..=32768).contains(&mh) && compatible(ver) => {
            PeerHello {
                ver,
                w: mw,
                h: mh,
                name: {
                    let n = safe_peer_name(name.trim());
                    if n.is_empty() {
                        "端末".into()
                    } else {
                        n
                    }
                },
                monitors: knit_common::proto::Monitor::summary(
                    &knit_common::proto::sanitize_monitors(&monitors),
                ),
            }
        }
        _ => return Err("invalid hello_ok".into()),
    };
    Ok(ClientHandshake {
        reader,
        writer: hw,
        peer,
    })
}

/// ハンドシェイクまで通った候補で本体セッションを始める。相手の情報を状態へ
/// 記録し、受信ループが終わるまで戻らない。確立後の切断は Err で返す:
/// 確立したのにすぐ切れる相手への高頻度再試行を抑えるため、呼び出し側の
/// バックオフはリセットしない(Windows 側と同じ条件)
fn client_session(handshake: ClientHandshake) -> Result<(), String> {
    let ClientHandshake {
        mut reader,
        writer: hw,
        peer,
    } = handshake;
    // 採用が決まってから記録する(却下した候補の情報を残さない)
    PEER_VERSION.store(peer.ver, Ordering::Relaxed);
    *WIN_SCREEN.lock().unwrap_or_else(|e| e.into_inner()) = (peer.w as f64, peer.h as f64);
    *PEER_NAME.lock().unwrap_or_else(|e| e.into_inner()) = peer.name;
    eprintln!(
        "[info] win screen {}x{} モニター: {}",
        peer.w, peer.h, peer.monitors
    );
    LAST_PONG_MS.store(now_ms(), Ordering::Relaxed);
    {
        let mut guard = STREAM_SLOT
            .get()
            .unwrap()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !crate::power::should_connect() {
            return Err("スリープ中のため接続を閉じます".into());
        }
        *guard = Some(hw);
        OUTBOUND_GENERATION.fetch_add(1, Ordering::SeqCst);
    }
    mark_connected();
    LAST_PONG_MS.store(now_ms(), Ordering::Relaxed);
    // 現在の ⌘キー設定を同期(クライアントモードの確立時)
    send_cfg();
    eprintln!("[conn] established");
    // クライアントモードは単一接続のため my_id 空(=常にアクティブ扱い)
    let bye = session_receive_loop(&mut reader, "", 0);
    on_disconnect();
    if bye {
        // 相手の Bye による正常終了(役割切替の再接続待ち等)。Ok として返し、
        // 呼び出し側のバックオフをリセットさせる(異常切断だけ待ち時間を進める)
        return Ok(());
    }
    // ここに来た=確立後に切れた(確立前の失敗はすべて上で return している)。
    // Err として返し、呼び出し側のバックオフを進ませたままにする
    Err("connection lost after established".into())
}

/// セッションを 1 本も始められなかった周回の理由(純関数。単体テストで守る)。
/// 却下(=TCP は繋がったがハンドシェイクで弾かれた)が 1 件でもあれば
/// 「相手が違う」、無ければ「どこにも繋がらない」。原因切り分けのログを分ける
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoSession {
    /// ハンドシェイクまで通らない候補しか無かった(トークン不一致・別の相手)
    Rejected,
    /// TCP の時点で繋がらなかった
    Unreachable,
}

fn no_session_reason(rejected: usize) -> NoSession {
    if rejected > 0 {
        NoSession::Rejected
    } else {
        NoSession::Unreachable
    }
}

/// 周回の残り候補を決める純関数。この周回で却下した相手(同じ IP)と重複を
/// 外し、元の順序を保つ。呼び出し側はここで残った候補だけをダイヤルする
/// (却下された相手を同じ周回で何度も試さないための判定)
fn candidate_queue(
    addrs: &[std::net::SocketAddr],
    rejected: &[std::net::IpAddr],
) -> Vec<std::net::SocketAddr> {
    let mut out: Vec<std::net::SocketAddr> = Vec::with_capacity(addrs.len());
    for a in addrs {
        if rejected.contains(&a.ip()) || out.contains(a) {
            continue;
        }
        out.push(*a);
    }
    out
}

/// 接続モード(KNIT_ROLE=client): Windows(サーバ)へ接続し続ける。
/// 待機は指数バックオフ+フルジッター。スリープ復帰・ネットワーク変化の
/// WAKE 通知で待機を飛ばしてすぐ再試行する。
/// generation は役割切替の世代: 周回ごとに比較し、変わっていたら自終了する
/// (切替側が WAKE.notify するため、待機中でも遅れず抜ける)
pub(crate) fn client_thread(
    generation: usize,
    host: Option<String>,
    port: u16,
    token: String,
    screen_w: f64,
    screen_h: f64,
) {
    let mut backoff = knit_common::retry::Backoff::new(
        Duration::from_millis(500),
        Duration::from_secs(10),
    );
    loop {
        if crate::role_generation_stale(generation) {
            eprintln!("[conn] 接続試行を終了しました(役割の切り替え・世代 {generation})");
            return;
        }
        if !crate::power::should_connect() {
            WAKE.sleep(Duration::from_secs(2));
            continue;
        }
        // 既知候補(KNIT_HOST・保存済みピア)へのダイヤルを LAN 発見と並行に始める:
        // 発見が応答しない環境(Tailscale・AP 隔離・相手が再起動中)では、従来は
        // 発見の満了 600ms を待ってから最初のダイヤルを撃っていた
        let known = knit_common::connect::known_candidates(host.as_deref(), port);
        // 既知候補を「接続済みの相手(認証結果から宛先トークンを解ける)」と
        // 「まだ分からない候補(従来のトークン)」に分け、認証済みを先に試す。
        // クライアント役の通常運用は宛先1台。複数台が混在する構成では同じ群の
        // 先頭のトークンを使う(設計書 §9-8 の残り)
        let mut authed: Vec<std::net::SocketAddr> = Vec::new();
        let mut unknown: Vec<std::net::SocketAddr> = Vec::new();
        let mut authed_token: Option<String> = None;
        for a in &known {
            match crate::conn::known_peer_token(a.ip()) {
                Some(tok) => {
                    authed.push(*a);
                    authed_token.get_or_insert(tok);
                }
                None => unknown.push(*a),
            }
        }
        let t0 = std::time::Instant::now();
        // この周回でハンドシェイクに失敗した(相手が違った)候補の IP。
        // 同じ周回の残りから外し、無駄な再試行をしない。次の周回では戻す
        // (相手が直る・なりすましが消える可能性を残す)
        let mut rejected: Vec<std::net::IpAddr> = Vec::new();
        let mut sessions = 0usize;
        for (addrs, tok) in [
            (authed, authed_token),
            (unknown, Some(token.clone())),
        ] {
            let Some(tok) = tok else { continue };
            if addrs.is_empty() {
                continue;
            }
            // 先頭は LAN 発見込みの従来経路で拾う(発見した相手は既知候補に
            // 無いため reachable_many では辿れない)。却下されたら残りの既知
            // 候補をその場で同時にダイヤルし、同じ周回のうちに順へ試す
            let mut queue: std::collections::VecDeque<(TcpStream, std::net::SocketAddr)> =
                std::collections::VecDeque::new();
            if let Some(first) =
                knit_common::connect::connect_first(&addrs, port, &tok, Duration::from_secs(3))
            {
                queue.push_back(first);
            }
            let mut rest_dialed = false;
            let mut attempted: Vec<std::net::SocketAddr> = Vec::new();
            while sessions == 0 {
                let Some((s, a)) = queue.pop_front() else {
                    // 残りの候補は、先頭が実際に却下されたときだけ繋ぎに行く
                    // (正常に繋がった周回で余分な TCP 接続を作らない)
                    if rest_dialed || attempted.is_empty() {
                        break;
                    }
                    rest_dialed = true;
                    let rest: Vec<std::net::SocketAddr> = candidate_queue(&addrs, &rejected)
                        .into_iter()
                        .filter(|c| !attempted.contains(c))
                        .collect();
                    if rest.is_empty() {
                        break;
                    }
                    queue.extend(knit_common::connect::reachable_many(
                        &rest,
                        Duration::from_secs(3),
                        rest.len(),
                    ));
                    continue;
                };
                // 同じ候補を二度試さない。未使用のストリームは drop で閉じる
                if attempted.contains(&a) || rejected.contains(&a.ip()) {
                    continue;
                }
                attempted.push(a);
                eprintln!("[conn] connected ({a}) in {}ms", t0.elapsed().as_millis());
                match client_handshake(s, &tok, screen_w, screen_h) {
                    Ok(handshake) => {
                        // まだ試していない候補の接続は閉じる(相手側の accept
                        // 直後のハンドシェイク待ちを残さない。Windows 側と同じ)
                        queue.clear();
                        // 採用が決まった候補だけを記録する(却下した相手の IP を
                        // PEER_IP に残すと、大容量経路・音声が別の相手へ出る)
                        *PEER_IP.lock().unwrap_or_else(|e| e.into_inner()) = Some(a.ip());
                        match client_session(handshake) {
                            Ok(()) => backoff.reset(),
                            Err(e) => eprintln!("[conn] {e}"),
                        }
                        sessions += 1;
                    }
                    Err(e) => {
                        // 「この候補は相手ではない」。同じ周回の次の候補へ進む
                        // (無認証の LAN 発見でなりすましが先に選ばれても、
                        //  正しい相手が残っていればその周回で繋がる)
                        eprintln!("[conn] {a} を却下: {e}");
                        rejected.push(a.ip());
                    }
                }
            }
            if sessions > 0 {
                break;
            }
        }
        if sessions == 0 {
            match no_session_reason(rejected.len()) {
                NoSession::Rejected => eprintln!(
                    "[conn] 候補 {} 件はすべて認証で拒否されました(トークン不一致か別の相手です)",
                    rejected.len()
                ),
                // 既知候補が無く LAN 発見も空: 待っても無駄なので次の周回まで眠る
                NoSession::Unreachable if known.is_empty() => {
                    eprintln!("[conn] 接続先が見つかりません")
                }
                NoSession::Unreachable => {
                    eprintln!("[conn] どの接続先にも繋がりません: {:?}", host)
                }
            }
        }
        let delay = backoff.next_delay();
        // 次の試行時刻を状態表示へ(未接続が続くときの「あと何秒」の見える化。
        // WAKE で待機を飛ばした場合は実際より長く出るが、過剰表示で害は無い)
        NEXT_RETRY_AT_MS.store(
            now_ms() + delay.as_millis() as u64,
            Ordering::Relaxed,
        );
        WAKE.sleep(delay);
    }
}

/// server_bind_retry_wait の境界: 切替直後の旧 listener 残存による一時的な
/// AddressInUse を再試行で跨ぎ、本当に占有されている場合のみ致命的へ落とす
#[cfg(test)]
mod server_bind_retry_tests {
    use super::server_bind_retry_wait;

    #[test]
    fn retries_a_few_times_then_gives_up() {
        // 初回〜9 回目までは 300ms の待ちを返す(計 3 秒で旧 listener の解放を待つ)
        for attempt in 0..10 {
            assert_eq!(
                server_bind_retry_wait(attempt),
                Some(std::time::Duration::from_millis(300)),
                "attempt {attempt} は再試行する"
            );
        }
        // 10 回目(=3 秒待っても空かなかった)はもう再試行しない
        assert_eq!(server_bind_retry_wait(10), None);
        assert_eq!(server_bind_retry_wait(99), None);
    }
}

/// 受信ループの行長上限: take(MAX_LINE+1) が巨大行の読み込みを切ることの境界
#[cfg(test)]
mod line_cap_tests {
    use super::MAX_LINE;
    use std::io::{BufRead, Read};

    /// 改行なしの巨大行は MAX_LINE+1 バイトで打ち切られ、長さ超として検出できる
    ///(take 無しの read_line は行末まで際限なく読み込み続ける)
    #[test]
    fn unbounded_line_without_newline_is_truncated_at_max_line() {
        let data = vec![b'a'; MAX_LINE as usize + 100];
        let mut reader = std::io::BufReader::new(&data[..]);
        let mut line = String::new();
        let n = (&mut reader)
            .take(MAX_LINE + 1)
            .read_line(&mut line)
            .unwrap();
        assert_eq!(n as u64, MAX_LINE + 1, "読み込みは上限+1 バイトで止まる");
        assert!(line.len() as u64 > MAX_LINE, "上限超として検出される");
    }

    /// ちょうど MAX_LINE バイト(改行込み)の行は切られずに読める
    #[test]
    fn exactly_max_line_bytes_pass_through() {
        let mut data = vec![b'a'; MAX_LINE as usize - 1];
        data.push(b'\n');
        let mut reader = std::io::BufReader::new(&data[..]);
        let mut line = String::new();
        let n = (&mut reader)
            .take(MAX_LINE + 1)
            .read_line(&mut line)
            .unwrap();
        assert_eq!(n as u64, MAX_LINE);
        assert_eq!(line.len() as u64, MAX_LINE, "ちょうど上限は検出対象にしない");
    }
}

#[cfg(test)]
mod rtt_degrade_tests {
    use super::rtt_degraded_check;

    #[test]
    fn 短い超過では案内しない() {
        // 80ms 超が始まって 9 秒ではまだ案内しない(境界: 継続 10 秒未満)
        let (guide, st) = rtt_degraded_check((0, 0), 120, 1_000);
        assert!(!guide);
        let (guide, st) = rtt_degraded_check(st, 120, 10_900);
        assert!(!guide);
        // 10 秒に達した時点で案内(初回は last_notify=0 → スロットル空き)
        let (guide, _) = rtt_degraded_check(st, 120, 11_000);
        assert!(guide);
    }

    #[test]
    fn 閾値未満に戻ったら継続をリセット() {
        let (_, st) = rtt_degraded_check((0, 0), 120, 1_000);
        let (guide, st) = rtt_degraded_check(st, 30, 5_000);
        assert!(!guide);
        assert_eq!(st.0, 0, "RTT が正常に戻ったら継続時刻はリセット");
        // 戻ってからまた超え始めたら、継続は最初から数え直し
        let (guide, st) = rtt_degraded_check(st, 120, 6_000);
        assert!(!guide);
        let (guide, _) = rtt_degraded_check(st, 120, 15_900);
        assert!(!guide, "再超過から 9.9 秒なのでまだ案内しない");
    }

    #[test]
    fn 案内後は10分間のスロットル() {
        let (_, st) = rtt_degraded_check((0, 0), 120, 1_000);
        let (guide, st) = rtt_degraded_check(st, 120, 11_000);
        assert!(guide);
        // 案内直後(継続は続いている)はスロットル内なので出さない
        let (guide, st) = rtt_degraded_check(st, 120, 30_000);
        assert!(!guide);
        // 10 分経てば再び案内(継続がまだ続いている想定)
        let (guide, _) = rtt_degraded_check(st, 120, 611_000);
        assert!(guide);
    }

    #[test]
    fn 閾値ちょうどは超過扱い() {
        // rtt=80 は「80ms 超」のログと同じ条件(>= 80)で超過扱い
        let (guide, st) = rtt_degraded_check((0, 0), 80, 1_000);
        assert!(!guide);
        let (guide, _) = rtt_degraded_check(st, 80, 11_000);
        assert!(guide);
        let (_, st) = rtt_degraded_check((0, 0), 79, 1_000);
        assert_eq!(st.0, 0, "79ms は正常扱いで開始もしない");
    }
}

/// [rtt] ログ行のスロットル(rtt_log_check): 毎秒の pong で出し続けると
/// 常駐運用のログ成長の主力になるため、劣化通知と同じ 10 分に 1 回まで絞る
#[cfg(test)]
mod rtt_log_tests {
    use super::rtt_log_check;

    #[test]
    fn 超過の初回は出力し以降は10分に1回() {
        // 未出力(last=0)なら 80ms 超の初回 pong ですぐ出す
        let (log, last) = rtt_log_check(0, 120, 1_000);
        assert!(log);
        assert_eq!(last, 1_000);
        // 以降の毎秒 pong(80ms 超が続く)ではスロットル内なので出さない
        for t in [2_000, 3_000, 60_000, 500_000] {
            let (log, next) = rtt_log_check(last, 120, t);
            assert!(!log, "10 分以内の {t}ms 時点では出力しない");
            assert_eq!(next, last, "不出力の間は last を更新しない");
        }
        // 10 分経てば再び出す(超過がまだ続いている想定)
        let (log, next) = rtt_log_check(last, 120, 601_000);
        assert!(log);
        assert_eq!(next, 601_000);
    }

    #[test]
    fn 閾値未満では出力も更新もしない() {
        // 79ms の pong では何も起こさない(継続リセットは rtt_degraded_check 側の役割)
        let (log, last) = rtt_log_check(1_000, 79, 2_000);
        assert!(!log);
        assert_eq!(last, 1_000, "last は更新しない");
        // 80ms ちょうどは「80ms 超」のログと同じ条件(>= 80)で対象
        let (log, _) = rtt_log_check(0, 80, 1_000);
        assert!(log);
    }

    #[test]
    fn 前回出力が遠い過去なら即出す() {
        // last が 10 分以上前なら継続の長さに関係なく出す
        let (log, _) = rtt_log_check(1_000, 95, 601_000);
        assert!(log);
        // 9 分 59 秒ならまだ出さない(境界)
        let (log, _) = rtt_log_check(1_000, 95, 600_999);
        assert!(!log);
    }
}

/// 受信コピーの書き込み結果の扱い: 失敗を「同期済み」にしない判定
#[cfg(test)]
mod clip_write_plan_tests {
    use super::clip_write_plan;

    #[test]
    fn success_advances_sync_and_clears_the_notice_latch() {
        let plan = clip_write_plan(true, false);
        assert!(plan.advance_sync, "書き込みが通ったら同期済みの印を進める");
        assert!(!plan.notify);
        assert!(!plan.notified, "次の失敗ではまた案内できるようラッチを戻す");
        // 直前の失敗でラッチが立っていても、成功で解除される
        assert!(!clip_write_plan(true, true).notified);
    }

    #[test]
    fn failure_keeps_sync_unsent_and_notifies_only_once() {
        // 落ちていた条件: 書き込みに失敗しても LAST_SYNC_COUNT を進めていた。
        // 進めるとそのコピーは再送されず、中身が消えたまま成功として扱われる
        let first = clip_write_plan(false, false);
        assert!(!first.advance_sync, "失敗時は同期済みの印を進めない");
        assert!(first.notify, "最初の失敗は利用者へ案内する");
        assert!(first.notified);
        // 失敗が続く間は案内を繰り返さない(通知の洪水を防ぐ)
        let again = clip_write_plan(false, first.notified);
        assert!(!again.advance_sync);
        assert!(!again.notify);
        assert!(again.notified);
    }
}

/// クライアント役の候補試行: ハンドシェイクで却下されたら同じ周回で次を試す
#[cfg(test)]
mod candidate_queue_tests {
    use super::{candidate_queue, no_session_reason, NoSession};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    fn addr(last: u8) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, last)), 24900)
    }

    #[test]
    fn rejected_peer_is_dropped_and_the_real_one_stays_in_the_same_round() {
        // 無認証の LAN 発見でなりすまし(先頭)が選ばれても、却下した後に
        // 本物が候補へ残る = 同じ周回のうちに次の候補を試せる
        let spoof = addr(10);
        let real = addr(20);
        assert_eq!(
            candidate_queue(&[spoof, real], &[spoof.ip()]),
            vec![real],
            "却下した相手だけを外し、残りは順序を保って試す"
        );
        // 本物まで却下されたら残りは空(その周回は諦めてバックオフする)
        assert!(candidate_queue(&[spoof, real], &[spoof.ip(), real.ip()]).is_empty());
    }

    #[test]
    fn same_ip_is_excluded_regardless_of_port_and_duplicates_collapse() {
        // 同じ IP は同じ相手とみなす(ポート違いでも却下を引き継ぐ)
        let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 30));
        let a = SocketAddr::new(ip, 24900);
        let b = SocketAddr::new(ip, 24901);
        assert!(candidate_queue(&[a, b], &[ip]).is_empty());
        // 重複候補は 1 回だけ(同じ相手へ二重にダイヤルしない)
        assert_eq!(candidate_queue(&[a, a, addr(31)], &[]), vec![a, addr(31)]);
    }

    #[test]
    fn round_without_a_single_session_distinguishes_rejection_from_unreachable() {
        assert_eq!(no_session_reason(0), NoSession::Unreachable);
        assert_eq!(no_session_reason(1), NoSession::Rejected);
        assert_eq!(no_session_reason(3), NoSession::Rejected);
    }
}
