    //! 複数の接続候補(有線直結・LAN・Tailscale 等)へ同時に接続を試み、最初に
    //! 繋がったものを使う。遅延の小さい経路ほど早く繋がるため、自然に最速経路が選ばれ、
    //! 一つが使えなくなっても次回の接続で別経路へ切り替わる
    use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
    use std::time::Duration;

    /// 接続先手動指定(KNIT_HOST)の入力検証。カンマ区切りの各要素が IP アドレス
    /// (IPv4/IPv6)として書けているかを確かめ、最初の不正要素を Err で返す
    /// (通知の文言に使う)。空欄=自動発見へ戻す指定のため空文字は Ok。
    /// Mac 設定の imp_save_host と Windows トレイの MENU_SAVEHOST が同じ基準で
    /// 検証するための共有関数(ホスト名は接続先指定で使わないため入力ミスを止める)
    pub fn validate_host_input(text: &str) -> Result<(), String> {
        if let Some(bad) = text
            .split(',')
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .find(|h| h.parse::<std::net::IpAddr>().is_err())
        {
            Err(bad.to_string())
        } else {
            Ok(())
        }
    }

    /// "host1,host2:port" のようなカンマ区切りを解決する(ポート省略時は既定ポート)
    pub fn parse_hosts(list: &str, port: u16) -> Vec<SocketAddr> {
        list.split(',')
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .flat_map(|h| {
                // [v6]:port 形式と素の IPv6 リテラル(: が複数)を IPv4/ホスト名と
                // 区別する。IPv6 に port を二重付与すると黙って解決に失敗する
                let with_port = if h.matches(':').count() > 1 {
                    if h.starts_with('[') {
                        h.to_string()
                    } else {
                        format!("[{h}]:{port}")
                    }
                } else if h.contains(':') {
                    h.to_string()
                } else {
                    format!("{h}:{port}")
                };
                match with_port.to_socket_addrs() {
                    Ok(mut it) => it.next(),
                    Err(e) => {
                        eprintln!("[conn] 接続先 {h} を解決できません: {e}");
                        None
                    }
                }
            })
            .collect()
    }

    /// 発見結果と手動指定を併合する(発見を先頭・IP+ポート単位で重複排除)。
    /// LAN 直と Tailscale を両方候補へ並べるため、first_reachable が自然に最速経路を採用する
    pub(crate) fn merge_candidates(
        found: Vec<std::net::IpAddr>,
        hosts: Option<&str>,
        port: u16,
    ) -> Vec<SocketAddr> {
        let mut addrs: Vec<SocketAddr> = found
            .into_iter()
            .map(|ip| SocketAddr::new(ip, port))
            .collect();
        if let Some(h) = hosts {
            for a in parse_hosts(h, port) {
                if !addrs.contains(&a) {
                    addrs.push(a);
                }
            }
        }
        addrs
    }

    /// 接続候補: LAN 自動発見の結果を先頭に、指定(KNIT_HOST)を併せて返す。
    /// 同じ LAN にいれば発見=LAN 直が最速で、いなければ指定へフォールバックする。
    /// Tailscale 経路は許可時(KNIT_ALLOW_TS=1)だけ候補に残す: 拒否時に試すと
    /// 遠隔の相手が受け入れ拒否へ延々と再試行し続けることになる
    pub fn resolve(hosts: Option<&str>, port: u16, token: &str) -> Vec<SocketAddr> {
        let found = crate::discover::seek_first_lan(port, token)
            .into_iter()
            .collect::<Vec<_>>();
        let mut candidates = merge_candidates(found, hosts, port);
        if hosts.is_none() {
            if let Some(peer) = crate::credentials::load_peer() {
                if !candidates.contains(&peer) {
                    candidates.push(peer);
                }
            }
        }
        retain_allowed(&mut candidates);
        candidates
    }

    /// Tailscale 経路は許可時(KNIT_ALLOW_TS=1)だけ候補に残す: 拒否時に試すと
    /// 遠隔の相手が受け入れ拒否へ延々と再試行し続けることになる
    fn retain_allowed(candidates: &mut Vec<SocketAddr>) {
        if !crate::net::tailscale_allowed() {
            candidates.retain(|a| !crate::net::is_tailscale(a.ip()));
        }
    }

    /// LAN 発見の満了(seek_first_lan の 600ms)を待たずにダイヤルできる既知候補。
    /// 優先順位と絞り込みは resolve と同じ(指定 → 保存済みピア、Tailscale は許可時のみ)
    pub fn known_candidates(hosts: Option<&str>, port: u16) -> Vec<SocketAddr> {
        let mut addrs = match hosts {
            Some(h) => parse_hosts(h, port),
            None => Vec::new(),
        };
        // 指定があるときは保存済みピアを混ぜない(resolve と同じ規則)
        if hosts.is_none() {
            if let Some(peer) = crate::credentials::load_peer() {
                if !addrs.contains(&peer) {
                    addrs.push(peer);
                }
            }
        }
        retain_allowed(&mut addrs);
        addrs
    }

    /// 1 候補へ繋ぎ、成功したら channel へ流す(first_reachable と connect_first の共通部分)
    fn dial(
        addr: SocketAddr,
        timeout: Duration,
        tx: &std::sync::mpsc::Sender<(TcpStream, SocketAddr)>,
    ) {
        if let Ok(s) = TcpStream::connect_timeout(&addr, timeout) {
            crate::net::tune_tcp(&s);
            let _ = tx.send((s, addr));
        }
    }

    /// 複数の候補へ同時にダイヤルし、繋がった順に最大 limit 本を返す。
    /// LAN 発見(無認証の UDP 応答)で悪意のある機器が先に選ばれても、認証に
    /// 失敗した時点で残りの候補を順に試せるようにするための入口。
    /// 全候補のダイヤルが終わったら(成功・失敗を問わず)timeout を待たずに戻る。
    /// limit を超えた接続はここで閉じる(呼び出し側へ持ち出さない)
    pub fn reachable_many(
        addrs: &[SocketAddr],
        timeout: Duration,
        limit: usize,
    ) -> Vec<(TcpStream, SocketAddr)> {
        if limit == 0 || addrs.is_empty() {
            return Vec::new();
        }
        let (tx, rx) = std::sync::mpsc::channel();
        for a in addrs.iter().copied() {
            let tx = tx.clone();
            std::thread::spawn(move || {
                let stream = TcpStream::connect_timeout(&a, timeout).ok().map(|s| {
                    crate::net::tune_tcp(&s);
                    s
                });
                // 受信側が既に戻っていれば送信は失敗し、ここでソケットが閉じる
                let _ = tx.send((stream, a));
            });
        }
        // 送信側を手放す: 全候補が終われば recv が即座に Err を返す
        drop(tx);
        let deadline = std::time::Instant::now() + timeout + Duration::from_millis(500);
        let mut finished = 0usize;
        let mut got = Vec::new();
        while finished < addrs.len() && got.len() < limit {
            let remain = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.recv_timeout(remain) {
                Ok((Some(s), a)) => {
                    finished += 1;
                    got.push((s, a));
                }
                Ok((None, _)) => finished += 1,
                // 期限切れ: 揃う前に timeout した分だけを返す
                Err(_) => break,
            }
        }
        got
    }

    /// 接続候補の試行順を決める。前回認証できたアドレスを先頭へ、認証に
    /// 失敗した直後の相手(now_ms < until)は末尾へ移す。除外はしない
    /// (時間が経てば末尾から自然に戻る)。期限切れの失敗記録は元の位置のまま。
    /// 直前まで失敗していた相手を先頭へ戻さないことを優先する
    pub fn order_candidates(
        addrs: Vec<SocketAddr>,
        last_authed: Option<IpAddr>,
        failed_until: &[(IpAddr, u64)],
        now_ms: u64,
    ) -> Vec<SocketAddr> {
        let is_failed = |a: &SocketAddr| {
            failed_until
                .iter()
                .any(|(ip, until)| *ip == a.ip() && now_ms < *until)
        };
        let mut head = Vec::new();
        let mut middle = Vec::new();
        let mut tail = Vec::new();
        for a in addrs {
            if is_failed(&a) {
                tail.push(a);
            } else if Some(a.ip()) == last_authed {
                head.push(a);
            } else {
                middle.push(a);
            }
        }
        head.extend(middle);
        head.extend(tail);
        head
    }

    pub fn first_reachable(
        addrs: &[SocketAddr],
        timeout: Duration,
    ) -> Option<(TcpStream, SocketAddr)> {
        // 従来どおり「最初に繋がった 1 本」で戻る(limit=1 で同じ性質)
        reachable_many(addrs, timeout, 1).into_iter().next()
    }

    /// 既知候補のダイヤルを LAN 発見へ僅かに道を譲る時間。LAN 内なら発見の応答は
    /// 数 ms で返るため、これだけ待っても従来どおり LAN 直が選ばれる
    const KNOWN_DIAL_HEAD_START: Duration = Duration::from_millis(100);

    /// 既知候補(known_candidates: KNIT_HOST・保存済みピア)へのダイヤルと LAN 発見を
    /// 並行に走らせ、最初に確立した 1 本を返す。従来は resolve が発見の満了(600ms)まで
    /// 待ってから最初のダイヤルを撃っていたため、発見が応答しない環境(Tailscale・
    /// AP 隔離・サブネット越え・相手が再起動中)では再接続 1 回ごとにその 600ms を
    /// 捨てていた。ここでは既知候補のダイヤルを先に始め、LAN 発見は並行して走らせる。
    /// 全滅した場合は送信側が全て消えるため、timeout を待たずに None を返す
    pub fn connect_first(
        known: &[SocketAddr],
        port: u16,
        token: &str,
        timeout: Duration,
    ) -> Option<(TcpStream, SocketAddr)> {
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let tx = tx.clone();
            let token = token.to_string();
            std::thread::spawn(move || {
                if let Some(ip) = crate::discover::seek_first_lan(port, &token) {
                    dial(SocketAddr::new(ip, port), timeout, &tx);
                }
            });
        }
        for a in known.iter().copied() {
            let tx = tx.clone();
            std::thread::spawn(move || {
                std::thread::sleep(KNOWN_DIAL_HEAD_START);
                dial(a, timeout, &tx);
            });
        }
        // 送信側を手放す: 全滅(発見の満了を含む)なら recv が即座に Err を返す
        drop(tx);
        rx.recv_timeout(timeout + Duration::from_millis(500)).ok()
    }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hosts_keeps_ipv6_literals_and_honors_explicit_ports() {
        assert_eq!(
            parse_hosts("[::1]:24900", 1234),
            vec![SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], 24900))]
        );
        assert_eq!(
            parse_hosts("::1", 1234),
            vec![SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], 1234))]
        );
        assert_eq!(
            parse_hosts("127.0.0.1:80", 1234),
            vec![SocketAddr::from(([127, 0, 0, 1], 80))]
        );
        assert_eq!(
            parse_hosts("127.0.0.1", 1234),
            vec![SocketAddr::from(([127, 0, 0, 1], 1234))]
        );
        assert!(parse_hosts("", 1234).is_empty());
    }

    /// 接続先入力の検証は Mac・Windows で同じ基準(IP のみ・カンマ区切り・空欄=解除)
    #[test]
    fn validate_host_input_reports_first_bad_element() {
        // 空欄・IP 単独・カンマ区切り・前後の空白は OK
        assert!(validate_host_input("").is_ok());
        assert!(validate_host_input("192.168.1.23").is_ok());
        assert!(validate_host_input(" 192.168.1.23 , ::1 ").is_ok());
        // ホスト名・ポート付き・空要素混じりは NG(最初の不正要素を返す)
        assert_eq!(
            validate_host_input("my-mac.local").unwrap_err(),
            "my-mac.local"
        );
        assert_eq!(validate_host_input("192.168.1.23:24900").unwrap_err(), "192.168.1.23:24900");
        assert_eq!(
            validate_host_input("::1, bad! , 10.0.0.5").unwrap_err(),
            "bad!"
        );
    }

    /// 既知候補(KNIT_HOST)があれば、LAN 発見の満了(600ms)を待たずに繋がること。
    /// 従来の resolve → first_reachable では発見が応答しない環境で 604ms かかっていた
    #[test]
    fn connect_first_dials_known_candidates_without_waiting_for_lan_discovery() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let known = known_candidates(Some(&addr.to_string()), addr.port());
        assert_eq!(known, vec![addr], "指定したアドレスがそのまま既知候補になる");
        let t = std::time::Instant::now();
        let (stream, picked) = connect_first(&known, addr.port(), "probe-token", Duration::from_secs(3))
            .expect("既知候補へは接続できる");
        assert_eq!(picked, addr);
        assert!(
            t.elapsed() < Duration::from_millis(300),
            "LAN 発見の満了待ちで遅れた: {:?}",
            t.elapsed()
        );
        drop(stream);
    }

    /// 2 本のうち片方は accept を遅らせても、両方が「繋がった候補」として
    /// 返ること(接続の成立は listen の backlog で決まり accept を待たない)。
    /// 1 本しか返さない旧 first_reachable では、認証に失敗した時点で
    /// 残りの正規の相手を試せなかった
    #[test]
    fn reachable_many_returns_every_connected_candidate() {
        use std::net::TcpListener;
        let first = TcpListener::bind("127.0.0.1:0").unwrap();
        let first_addr = first.local_addr().unwrap();
        let second = TcpListener::bind("127.0.0.1:0").unwrap();
        let second_addr = second.local_addr().unwrap();
        // 片方の accept を遅らせる(接続の成立順には影響しない)
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            let _ = second.accept();
        });
        std::thread::spawn(move || {
            let _ = first.accept();
        });

        let started = std::time::Instant::now();
        let got = reachable_many(&[first_addr, second_addr], Duration::from_secs(3), 8);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "accept を待たずに戻る: {:?}",
            started.elapsed()
        );
        let mut addrs: Vec<SocketAddr> = got.iter().map(|(_, a)| *a).collect();
        addrs.sort();
        let mut want = vec![first_addr, second_addr];
        want.sort();
        assert_eq!(addrs, want, "両方の候補が返る");
    }

    /// limit を超えた接続は返さない(呼び出し側が握る本数を制限できる)
    #[test]
    fn reachable_many_honors_the_limit() {
        use std::net::TcpListener;
        let listeners: Vec<TcpListener> = (0..3)
            .map(|_| TcpListener::bind("127.0.0.1:0").unwrap())
            .collect();
        let addrs: Vec<SocketAddr> = listeners.iter().map(|l| l.local_addr().unwrap()).collect();
        for l in &listeners {
            let l = l.try_clone().unwrap();
            std::thread::spawn(move || {
                let _ = l.accept();
            });
        }
        let got = reachable_many(&addrs, Duration::from_secs(3), 2);
        assert_eq!(got.len(), 2, "limit 本までしか返さない");
        assert!(
            got.iter().all(|(_, a)| addrs.contains(a)),
            "返した相手は候補のいずれか: {got:?}"
        );
        // limit=0 はダイヤルしない
        assert!(reachable_many(&addrs, Duration::from_secs(1), 0).is_empty());
    }

    /// 誰も待ち受けていないポートはスキップし、繋がった候補だけを返す。
    /// 全候補のダイヤルが終わるため、timeout を待たずに戻る
    #[test]
    fn reachable_many_skips_closed_ports() {
        use std::net::TcpListener;
        let open = TcpListener::bind("127.0.0.1:0").unwrap();
        let open_addr = open.local_addr().unwrap();
        std::thread::spawn(move || {
            let _ = open.accept();
        });
        let closed_addr = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let a = l.local_addr().unwrap();
            drop(l); // 閉じた=確実に誰も待ち受けていない
            a
        };
        let started = std::time::Instant::now();
        let got = reachable_many(&[closed_addr, open_addr], Duration::from_secs(5), 8);
        assert_eq!(got.len(), 1, "閉じたポートは返らない: {got:?}");
        assert_eq!(got[0].1, open_addr);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "全滅側のダイヤル終了を待って戻る: {:?}",
            started.elapsed()
        );
    }

    /// 候補の並べ替え: 前回認証できた相手を先頭、直前に失敗した相手は末尾。
    /// 失敗記録は削除せず、期限が切れたものは元の位置に残す
    #[test]
    fn order_candidates_prefers_last_authed_and_defers_recent_failures() {
        let a = |ip: [u8; 4]| SocketAddr::from((ip, 24900));
        let addrs = vec![a([10, 0, 0, 1]), a([10, 0, 0, 2]), a([10, 0, 0, 3]), a([10, 0, 0, 4])];
        let ip = |v: [u8; 4]| IpAddr::from(v);
        // 10.0.0.2 は直前に失敗(now < until)、10.0.0.4 の失敗は期限切れ。
        // 10.0.0.3 が前回認証できた相手
        let ordered = order_candidates(
            addrs.clone(),
            Some(ip([10, 0, 0, 3])),
            &[(ip([10, 0, 0, 2]), 2_000), (ip([10, 0, 0, 4]), 1_000)],
            1_500,
        );
        assert_eq!(
            ordered,
            vec![a([10, 0, 0, 3]), a([10, 0, 0, 1]), a([10, 0, 0, 4]), a([10, 0, 0, 2])],
            "先頭=前回認証・末尾=直前の失敗・期限切れは元の相対位置"
        );
        assert_eq!(ordered.len(), addrs.len(), "候補を削除しない");
        // 前回認証の記録が無ければ並びはそのまま(失敗だけ末尾へ)
        assert_eq!(
            order_candidates(addrs.clone(), None, &[], 0),
            addrs,
            "記録が無ければ触らない"
        );
        // 直前まで失敗していた相手は、前回認証の記録があっても先頭にしない
        assert_eq!(
            order_candidates(
                vec![a([10, 0, 0, 1]), a([10, 0, 0, 2])],
                Some(ip([10, 0, 0, 2])),
                &[(ip([10, 0, 0, 2]), 9_000)],
                1_000,
            ),
            vec![a([10, 0, 0, 1]), a([10, 0, 0, 2])]
        );
    }

    /// どの候補も繋がらず LAN 発見も空なら、connect の timeout(3 秒)を待たずに
    /// None を返す(全滅時は送信側が消えるため即座に返る性質を固定する)
    #[test]
    fn connect_first_gives_up_when_every_candidate_is_dead() {
        let port = {
            // bind してすぐ閉じる=確実に誰も待ち受けていないポート
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let known = vec![SocketAddr::from(([127, 0, 0, 1], port))];
        let t = std::time::Instant::now();
        let got = connect_first(&known, port, "probe-token", Duration::from_secs(5));
        assert!(got.is_none(), "誰もいなければ None");
        assert!(
            t.elapsed() < Duration::from_millis(2500),
            "全滅時に timeout まで待った: {:?}",
            t.elapsed()
        );
    }
}
