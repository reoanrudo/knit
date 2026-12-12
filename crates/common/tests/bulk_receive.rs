//! 大容量経路の受信強化(版 14)の結合試験。フォルダ展開・内容ハッシュ検証・
//! 原子的配置・パス遷移の拒否・キャンセルを、実際のフレーム列で確認する。
use std::io::Cursor;
use std::path::PathBuf;
use knit_common::bulk;

struct Temp(PathBuf);
impl Temp {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "knit-rx-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(p.join("received")).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 送信側のフレーム列を Receiver へ通して、完了イベントを返す
fn deliver(wire: &[u8], dir: &std::path::Path) -> Vec<bulk::Event> {
    let mut rx = bulk::Receiver::new(dir);
    let mut reader = Cursor::new(wire);
    let mut frame = Vec::new();
    let mut events = Vec::new();
    while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
        if let Some(e) = rx.feed(kind, &frame) {
            events.push(e);
        }
    }
    events
}

fn make_tree(base: &std::path::Path) -> std::path::PathBuf {
    let root = base.join("資料フォルダ");
    std::fs::create_dir_all(root.join("sub/deep")).unwrap();
    std::fs::write(root.join("a.txt"), b"alpha").unwrap();
    std::fs::write(root.join("sub/b.bin"), vec![7u8; 300 * 1024]).unwrap();
    std::fs::write(root.join("sub/deep/c.md"), b"# nested").unwrap();
    // 空フォルダ・隠しファイル相当も混ぜる
    std::fs::create_dir_all(root.join("empty")).unwrap();
    std::fs::write(root.join(".hidden"), b"dot").unwrap();
    root
}

#[test]
fn folder_drag_roundtrips_with_structure_content_and_mtime() {
    let temp = Temp::new("folder");
    let root = make_tree(&temp.0);
    let paths = vec![root.clone(), temp.0.join("単独.txt")];
    std::fs::write(temp.0.join("単独.txt"), b"single").unwrap();
    let entries = bulk::collect(&paths, true, true, false).unwrap();
    assert_eq!(entries.len(), 5, "空フォルダは対象外: {entries:#?}");
    let total = bulk::entries_total(&entries);

    let mut wire = Vec::new();
    let sent = bulk::send_entries(
        &mut wire,
        &entries,
        true,
        Some(1234),
        &mut || false,
        &mut |_, _, _| {},
    )
    .unwrap();
    assert_eq!(sent.sent, 5);

    let dst = temp.0.join("received");
    let events = deliver(&wire, &dst);
    assert_eq!(events.len(), 1);
    let bulk::Event::Files {
        paths: got,
        drag_id,
        failed,
        ..
    } = &events[0]
    else {
        panic!("files event expected");
    };
    assert_eq!(drag_id, &Some(1234));
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(got.len(), 5);
    // 構造の再現(相対パス)。区切りはプラットフォーム依存(Windows は `\`)なので、
    // 構造の比較のために `/` へ正規化する(以前は Windows CI がここで落ちていた)
    let names: Vec<String> = got
        .iter()
        .map(|p| {
            p.strip_prefix(&dst)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    for expect in [
        "資料フォルダ/a.txt",
        "資料フォルダ/.hidden",
        "資料フォルダ/sub/b.bin",
        "資料フォルダ/sub/deep/c.md",
        "単独.txt",
    ] {
        assert!(
            names.iter().any(|n| n == expect),
            "{expect} が無い: {names:?}"
        );
    }
    // 内容と合計
    assert_eq!(
        std::fs::read(dst.join("資料フォルダ/sub/deep/c.md")).unwrap(),
        b"# nested"
    );
    let sum: u64 = got.iter().map(|p| std::fs::metadata(p).unwrap().len()).sum();
    assert_eq!(sum, total);
    // mtime の復元(秒精度)
    let src_mtime = std::fs::metadata(root.join("a.txt"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let dst_mtime = std::fs::metadata(dst.join("資料フォルダ/a.txt"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert_eq!(src_mtime, dst_mtime, "更新日時が保持される");
    // 受信ファイルに一時ファイルが残っていない
    for p in std::fs::read_dir(&dst).unwrap().flatten() {
        assert!(
            !p.file_name().to_string_lossy().starts_with(".knit-"),
            "一時ファイルが残留: {:?}",
            p.path()
        );
    }
}

#[test]
fn folder_to_a_legacy_peer_is_rejected_by_the_entry_point() {
    let temp = Temp::new("legacy");
    let root = make_tree(&temp.0);
    // 旧版相手向けの入口(allow_dirs=false)はフォルダを拒否する
    assert!(
        bulk::collect(std::slice::from_ref(&root), true, false, false).is_err(),
        "旧版へのフォルダ送信はエラー"
    );
    // 通常送信(非 strict)はフォルダを黙って飛ばす(従来動作)
    let entries = bulk::collect(std::slice::from_ref(&root), false, false, false).unwrap();
    assert!(entries.is_empty());
}

#[test]
fn corrupted_content_is_detected_by_hash_and_not_published() {
    let temp = Temp::new("hash");
    let src = temp.0.join("payload.bin");
    std::fs::write(&src, b"correct bytes").unwrap();
    let entries = bulk::collect(std::slice::from_ref(&src), true, true, false).unwrap();
    let mut wire = Vec::new();
    bulk::send_entries(&mut wire, &entries, false, None, &mut || false, &mut |_, _, _| {}).unwrap();

    // 経路で 1 バイト崩れた体で DATA を書き換える(FILE_BEGIN と FILE_END はそのまま)
    let mut tampered = wire.clone();
    let pos = tampered
        .windows(4)
        .position(|w| w == b"corr")
        .expect("DATA 内のバイト列を見つける");
    tampered[pos] = b'C';
    let dst = temp.0.join("received");
    let events = deliver(&tampered, &dst);
    assert_eq!(events.len(), 1);
    let bulk::Event::Files { paths, failed, .. } = &events[0] else {
        panic!("files event expected");
    };
    assert!(paths.is_empty(), "改ざんファイルは公開しない: {paths:?}");
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(failed[0].1.contains("検証"), "{}", failed[0].1);
    assert!(!dst.join("payload.bin").exists());

    // 原本は普通に届く
    let events = deliver(&wire, &dst);
    let bulk::Event::Files { paths, failed, .. } = &events[0] else {
        panic!("files event expected");
    };
    assert!(failed.is_empty());
    assert_eq!(std::fs::read(&paths[0]).unwrap(), b"correct bytes");
}

#[test]
fn path_traversal_and_invalid_names_are_rejected_per_file() {
    let temp = Temp::new("traversal");
    let dst = temp.0.join("received");
    let mut rx = bulk::Receiver::new(&dst);
    for bad in [
        "../escape.txt",  // 遷移
        "a/../../escape", // 深い位置からの遷移
        "/absolute.txt",  // 絶対パス(先頭の空コンポーネント)
        "a//b.txt",       // 空コンポーネント
        "x/",             // 末尾区切り
    ] {
        let head = format!(r#"{{"name":"{bad}","size":1}}"#);
        rx.feed(bulk::FILE_BEGIN, head.as_bytes());
        rx.feed(bulk::DATA, b"z");
        rx.feed(bulk::FILE_END, &[0u8; 32]);
    }
    // 正常ファイルも混ぜる: 不正な名前があってもバッチは続行する
    //(ハッシュは旧版送信側を模して空 body = 検証スキップ)
    rx.feed(bulk::FILE_BEGIN, br#"{"name":"ok.txt","size":1}"#);
    rx.feed(bulk::DATA, b"z");
    rx.feed(bulk::FILE_END, &[]);
    let bulk::Event::Files { paths, failed, .. } =
        rx.feed(bulk::BATCH_END, &[]).expect("event")
    else {
        panic!("files event expected");
    };
    assert_eq!(failed.len(), 5, "不正名は全て拒否: {failed:?}");
    assert_eq!(paths.len(), 1, "正常ファイルは保存される: {paths:?}");
    assert!(!temp.0.join("escape.txt").exists(), "受信フォルダの外へ出ない");
    assert!(!temp.0.join("received/escape").exists());
}

#[test]
fn duplicate_names_in_one_batch_are_both_kept() {
    let temp = Temp::new("dup");
    let a = temp.0.join("same.txt");
    std::fs::write(&a, b"first").unwrap();
    let entries = vec![
        bulk::OutFile {
            src: a.clone(),
            name: "same.txt".into(),
            size: 5,
            mtime: 0,
            is_dir: false,
        },
        bulk::OutFile {
            src: a.clone(),
            name: "same.txt".into(),
            size: 5,
            mtime: 0,
            is_dir: false,
        },
    ];
    let mut wire = Vec::new();
    bulk::send_entries(&mut wire, &entries, false, None, &mut || false, &mut |_, _, _| {})
        .unwrap();
    let dst = temp.0.join("received");
    let bulk::Event::Files { paths, failed, renamed, .. } = &deliver(&wire, &dst)[0] else {
        panic!("files event expected");
    };
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(*renamed, 1, "1 件が「名前 (n)」へ保存されたことが報告される");
    assert_eq!(paths.len(), 2, "同名を上書きしない: {paths:?}");
    let names: Vec<String> = paths
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert!(names.contains(&"same.txt".to_string()));
    assert!(names.contains(&"same (1).txt".to_string()));
    assert_eq!(std::fs::read(dst.join("same (1).txt")).unwrap(), b"first");
}

#[test]
fn cancel_mid_transfer_reports_interrupted_and_cleanup_removes_all_drag_files() {
    let temp = Temp::new("cancel");
    let src = temp.0.join("big.bin");
    std::fs::write(&src, vec![9u8; 700 * 1024]).unwrap();
    let entries = bulk::collect(std::slice::from_ref(&src), true, true, false).unwrap();
    let mut wire = Vec::new();
    let mut chunks = 0;
    let err = bulk::send_entries(
        &mut wire,
        &entries,
        true,
        Some(77),
        &mut || {
            chunks += 1;
            chunks > 2
        },
        &mut |_, _, _| {},
    )
    .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);

    // 途中までのフレームを受信させ、切断(Drop)でドラッグ分が全削除されること
    let dst = temp.0.join("received");
    {
        let mut rx = bulk::Receiver::new(&dst);
        let mut reader = Cursor::new(&wire);
        let mut frame = Vec::new();
        while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
            let _ = rx.feed(kind, &frame);
        }
    }
    assert!(
        std::fs::read_dir(&dst).unwrap().count() == 0,
        "キャンセル済みドラッグの実体を残さない"
    );
}

/// 衝突ポリシーを固定して受信させる(グローバル設定を触らないので並列安全)
fn deliver_with(
    wire: &[u8],
    dir: &std::path::Path,
    policy: knit_common::files::Collision,
) -> Vec<bulk::Event> {
    let mut rx = bulk::Receiver::new(dir).with_collision(policy);
    let mut reader = Cursor::new(wire);
    let mut frame = Vec::new();
    let mut events = Vec::new();
    while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
        if let Some(e) = rx.feed(kind, &frame) {
            events.push(e);
        }
    }
    events
}

/// フレーム列の DATA 実バイト数(レジュームで「送り直していない」ことの測定)
fn data_bytes(wire: &[u8]) -> u64 {
    let mut reader = Cursor::new(wire);
    let mut frame = Vec::new();
    let mut total = 0u64;
    while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
        if kind == bulk::DATA {
            total += frame.len() as u64;
        }
    }
    total
}

/// 続きから受ける受信器でフレーム列を通し、完了イベントを返す
fn deliver_resumed(wire: &[u8], dir: &std::path::Path) -> Vec<bulk::Event> {
    let mut rx = bulk::Receiver::new(dir).with_resume(true);
    let mut reader = Cursor::new(wire);
    let mut frame = Vec::new();
    let mut events = Vec::new();
    while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
        if let Some(e) = rx.feed(kind, &frame) {
            events.push(e);
        }
    }
    events
}

#[test]
fn interrupted_transfer_resumes_from_the_received_prefix() {
    let temp = Temp::new("resume");
    let src = temp.0.join("big.bin");
    // CHUNK(256KiB)より十分大きくして、途中で確実に止める
    let data: Vec<u8> = (0..2 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&src, &data).unwrap();
    let entries = bulk::collect(std::slice::from_ref(&src), true, true, false).unwrap();

    // 1回目: 途中で中止する(受信側は resume オンなので部分を残す)
    let mut wire1 = Vec::new();
    let mut chunks = 0u32;
    let _ = bulk::send_entries(
        &mut wire1,
        &entries,
        false,
        None,
        &mut || {
            chunks += 1;
            chunks > 2
        },
        &mut |_, _, _| {},
    );
    let offset = data_bytes(&wire1);
    assert!(offset > 0 && offset < data.len() as u64, "途中までで止まる");
    let dst = temp.0.join("received");
    {
        let mut rx = bulk::Receiver::new(&dst).with_resume(true);
        let mut reader = Cursor::new(&wire1);
        let mut frame = Vec::new();
        while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
            let _ = rx.feed(kind, &frame);
        }
    }
    assert!(!dst.join("big.bin").exists(), "未完の実体は公開しない");
    let store = dst.join(knit_common::files::RESUME_DIR);
    assert_eq!(
        std::fs::read_dir(&store).unwrap().count(),
        1,
        "部分を1件だけ残す"
    );

    // 2回目: 受信済みバイトを送り直さず、続きだけを送る
    let mut wire2 = Vec::new();
    bulk::send_entries_from(&mut wire2, &entries, &[offset], false, None, &mut || false, &mut |_, _, _| {})
        .unwrap();
    assert_eq!(
        data_bytes(&wire2),
        data.len() as u64 - offset,
        "受信済みの分を送り直さない"
    );
    let events = deliver_resumed(&wire2, &dst);
    assert!(dst.join("big.bin").exists(), "続きから完了して公開される");
    assert_eq!(std::fs::read(dst.join("big.bin")).unwrap(), data, "内容が一致");
    let bulk::Event::Files { failed, .. } = &events[0] else {
        panic!("完了イベントが無い");
    };
    assert!(failed.is_empty(), "続きの照合と全体ハッシュが通る");
}

/// 版18の交渉: 部分から位置を作り、entries に対応付ける(前置は返さない)。
/// 応答なしのタイムアウトは「先頭から」
#[test]
fn resume_negotiation_reports_positions_and_maps_offsets() {
    let temp = Temp::new("resume-nego");
    let dir = temp.0.join("store");
    std::fs::create_dir_all(&dir).unwrap();
    let tmp = dir.join(".knit-0000000000000001.part");
    std::fs::write(&tmp, b"0123456789").unwrap();
    knit_common::files::retain_partial(&dir, "a.bin", 100, 5, &tmp).unwrap();
    let items = vec![knit_common::proto::ResumeItem {
        rel: "a.bin".into(),
        size: 100,
        mtime: 5,
    }];
    let positions = bulk::resume_positions(&dir, &items);
    assert_eq!(positions.len(), 1);
    assert_eq!(positions[0].offset, 10);
    assert_eq!(positions[0].prefix, "", "前置ハッシュは返さない(部分を読まない)");
    // 読めない部分でも位置は返る: prefix_hash を呼んでいた旧実装は
    // ここで open に失敗して positions が空になっていた
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let partial = knit_common::files::find_partial(&dir, "a.bin", 100, 5)
            .unwrap()
            .0;
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = bulk::resume_positions(&dir, &items);
        assert_eq!(unreadable.len(), 1, "内容を読まずに位置だけ返す");
        assert_eq!(unreadable[0].offset, 10);
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    let src = temp.0.join("src.bin");
    std::fs::write(&src, vec![1u8; 100]).unwrap();
    let entries = bulk::collect(std::slice::from_ref(&src), true, true, false).unwrap();
    // 名前が一致しない応答は先頭から
    assert_eq!(bulk::resume_offsets_of(&entries, &positions), vec![0]);
    let exact = vec![knit_common::proto::ResumePos {
        rel: entries[0].name.clone(),
        offset: 40,
        prefix: "00".repeat(32),
    }];
    assert_eq!(bulk::resume_offsets_of(&entries, &exact), vec![40]);

    // 応答が無いときは空で、待ちも短く終わる
    let started = std::time::Instant::now();
    assert!(bulk::wait_resume_state(u64::MAX, std::time::Duration::from_millis(30)).is_empty());
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

#[test]
fn explicit_cancel_asks_the_receiver_to_drop_partials() {
    let temp = Temp::new("resume-cancel");
    let src = temp.0.join("big.bin");
    std::fs::write(&src, vec![3u8; 600 * 1024]).unwrap();
    let entries = bulk::collect(std::slice::from_ref(&src), true, true, false).unwrap();
    let mut wire = Vec::new();
    let mut chunks = 0u32;
    let _ = bulk::send_entries_from(
        &mut wire,
        &entries,
        &[0],
        false,
        None,
        &mut || {
            chunks += 1;
            chunks > 1
        },
        &mut |_, _, _| {},
    );
    let mut reader = Cursor::new(&wire);
    let mut frame = Vec::new();
    let mut saw_drop = false;
    while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
        if kind == bulk::RESUME_DROP {
            saw_drop = true;
            let items: Vec<knit_common::proto::ResumeItem> =
                serde_json::from_slice(&frame).unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].rel, "big.bin");
        }
    }
    assert!(saw_drop, "明示中止は部分の破棄を伝える");
}

#[test]
fn resume_with_a_wrong_prefix_against_a_real_partial_fails_and_discards_it() {
    let temp = Temp::new("resume-wrong-prefix");
    let dst = temp.0.join("received");
    let tmp = temp.0.join("held.part");
    std::fs::write(&tmp, b"hello").unwrap();
    knit_common::files::retain_partial(&dst, "p.bin", 10, 0, &tmp).unwrap();
    let mut wire = Vec::new();
    let head = r#"{"name":"p.bin","size":10,"mtime":0,"offset":5,"prefix":"00"}"#;
    bulk::write_frame(&mut wire, bulk::FILE_BEGIN, head.as_bytes()).unwrap();
    bulk::write_frame(&mut wire, bulk::BATCH_END, &[]).unwrap();
    let events = deliver_resumed(&wire, &dst);
    let bulk::Event::Files { failed, paths, .. } = &events[0] else {
        panic!("失敗が報告されない");
    };
    assert_eq!(failed.len(), 1, "前置ハッシュ不一致は失敗");
    assert!(paths.is_empty(), "公開しない");
    assert!(
        knit_common::files::find_partial(&dst, "p.bin", 10, 0).is_none(),
        "不一致の部分は捨てる(次回は先頭から)"
    );
}

/// 前置ハッシュを送らない相手(旧版・空)でも、一致する部分があれば続きから
/// 受けてよい。正しさは FILE_END の全体ハッシュで守る
#[test]
fn resume_without_a_prefix_still_continues_from_the_partial() {
    let temp = Temp::new("resume-no-prefix");
    let dst = temp.0.join("received");
    let data: Vec<u8> = (0..64 * 1024u32).map(|i| (i % 251) as u8).collect();
    let offset = 1000u64;
    let size = data.len() as u64;
    let mtime = 1_700_000_000u64;
    let store = dst.join(knit_common::files::RESUME_DIR);
    std::fs::create_dir_all(&store).unwrap();
    let held = store.join(".knit-00000000000000aa.part");
    std::fs::write(&held, &data[..offset as usize]).unwrap();
    knit_common::files::retain_partial(&dst, "big.bin", size, mtime, &held).unwrap();

    let mut wire = Vec::new();
    // 旧版の送信側: offset はあるが prefix は載せない
    let head =
        format!(r#"{{"name":"big.bin","size":{size},"mtime":{mtime},"offset":{offset}}}"#);
    bulk::write_frame(&mut wire, bulk::FILE_BEGIN, head.as_bytes()).unwrap();
    for chunk in data[offset as usize..].chunks(bulk::CHUNK) {
        bulk::write_frame(&mut wire, bulk::DATA, chunk).unwrap();
    }
    use blake2::{Blake2s256, Digest};
    let digest = Blake2s256::digest(&data);
    bulk::write_frame(&mut wire, bulk::FILE_END, &digest[..]).unwrap();
    bulk::write_frame(&mut wire, bulk::BATCH_END, &[]).unwrap();

    let events = deliver_resumed(&wire, &dst);
    let bulk::Event::Files { failed, .. } = &events[0] else {
        panic!("完了イベントが無い");
    };
    assert!(failed.is_empty(), "前置が無くても全体ハッシュで守る");
    assert_eq!(
        std::fs::read(dst.join("big.bin")).unwrap(),
        data,
        "続きから完成して公開される"
    );
}

#[test]
fn resume_offsets_of_reserves_the_partial_for_the_first_of_duplicate_names() {
    let entries = vec![
        bulk::OutFile {
            src: PathBuf::from("/tmp/one/a.txt"),
            name: "a.txt".into(),
            size: 10,
            mtime: 0,
            is_dir: false,
        },
        bulk::OutFile {
            src: PathBuf::from("/tmp/two/a.txt"),
            name: "a.txt".into(),
            size: 10,
            mtime: 0,
            is_dir: false,
        },
        bulk::OutFile {
            src: PathBuf::from("/tmp/c.txt"),
            name: "c.txt".into(),
            size: 10,
            mtime: 0,
            is_dir: false,
        },
    ];
    let positions = vec![knit_common::proto::ResumePos {
        rel: "a.txt".into(),
        offset: 4,
        prefix: "00".into(),
    }];
    assert_eq!(bulk::resume_offsets_of(&entries, &positions), vec![4, 0, 0]);
}

#[test]
fn resume_with_a_mismatched_prefix_fails_instead_of_publishing() {
    let temp = Temp::new("resume-bad");
    let dst = temp.0.join("received");
    let src = temp.0.join("big.bin");
    std::fs::write(&src, vec![7u8; 64 * 1024]).unwrap();
    let entries = bulk::collect(std::slice::from_ref(&src), true, true, false).unwrap();
    let size = entries[0].size;
    let mtime = entries[0].mtime;
    let mut wire = Vec::new();
    let head = format!(
        r#"{{"name":"big.bin","size":{size},"mtime":{mtime},"offset":1000,"prefix":"{}"}}"#,
        "00".repeat(32)
    );
    bulk::write_frame(&mut wire, bulk::FILE_BEGIN, head.as_bytes()).unwrap();
    bulk::write_frame(&mut wire, bulk::BATCH_END, &[]).unwrap();
    let events = deliver_resumed(&wire, &dst);
    assert!(!dst.join("big.bin").exists(), "不一致の続きは公開しない");
    let bulk::Event::Files { failed, .. } = &events[0] else {
        panic!("失敗が報告されない");
    };
    assert_eq!(failed.len(), 1, "理由つきで失敗する");
}

#[test]
fn overwrite_policy_replaces_the_existing_file_and_counts_it() {
    let temp = Temp::new("collide-overwrite");
    let dst = temp.0.join("received");
    std::fs::write(dst.join("同名.txt"), b"old").unwrap();
    let src = temp.0.join("同名.txt");
    std::fs::write(&src, b"new").unwrap();
    let entries = bulk::collect(std::slice::from_ref(&src), true, true, false).unwrap();
    let mut wire = Vec::new();
    bulk::send_entries(&mut wire, &entries, false, None, &mut || false, &mut |_, _, _| {})
        .unwrap();
    let events = deliver_with(&wire, &dst, knit_common::files::Collision::Overwrite);
    assert_eq!(std::fs::read(dst.join("同名.txt")).unwrap(), b"new", "既存を置き換える");
    let bulk::Event::Files {
        paths,
        replaced,
        renamed,
        failed,
        disposable,
        ..
    } = &events[0]
    else {
        panic!("完了イベントが無い");
    };
    assert_eq!(*replaced, 1, "置き換えた件数を報告する");
    assert_eq!(*renamed, 0);
    assert!(failed.is_empty());
    assert_eq!(paths.len(), 1);
    assert!(
        disposable.is_empty(),
        "Overwrite で再利用した既存パスは中断時に消してはいけない: {disposable:?}"
    );
}

#[test]
fn skip_policy_keeps_the_existing_file_and_reports_as_accepted() {
    let temp = Temp::new("collide-skip");
    let dst = temp.0.join("received");
    std::fs::write(dst.join("同名.txt"), b"old").unwrap();
    let src = temp.0.join("同名.txt");
    std::fs::write(&src, b"new").unwrap();
    let entries = bulk::collect(std::slice::from_ref(&src), true, true, false).unwrap();
    let mut wire = Vec::new();
    bulk::send_entries(&mut wire, &entries, false, None, &mut || false, &mut |_, _, _| {})
        .unwrap();
    let events = deliver_with(&wire, &dst, knit_common::files::Collision::Skip);
    assert_eq!(std::fs::read(dst.join("同名.txt")).unwrap(), b"old", "既存は変えない");
    let bulk::Event::Files { paths, skipped, replaced, failed, .. } = &events[0] else {
        panic!("完了イベントが無い");
    };
    assert_eq!(*skipped, 1, "スキップした件数を報告する");
    assert_eq!(*replaced, 0);
    assert!(failed.is_empty(), "スキップは失敗ではない");
    assert!(paths.is_empty(), "実体は作らない");
}

#[test]
fn skip_policy_skips_an_existing_empty_folder_instead_of_duplicating_it() {
    let temp = Temp::new("collide-dir-skip");
    let dst = temp.0.join("received");
    std::fs::create_dir_all(dst.join("写真")).unwrap();
    let mut wire = Vec::new();
    let head = r#"{"name":"写真","size":0,"mtime":0,"dir":1}"#;
    bulk::write_frame(&mut wire, bulk::FILE_BEGIN, head.as_bytes()).unwrap();
    bulk::write_frame(&mut wire, bulk::BATCH_END, &[]).unwrap();
    let events = deliver_with(&wire, &dst, knit_common::files::Collision::Skip);
    let bulk::Event::Files { paths, skipped, .. } = &events[0] else {
        panic!("完了イベントが無い");
    };
    assert_eq!(*skipped, 1, "既存フォルダはスキップとして数える");
    assert!(paths.is_empty(), "実体は作らない");
    assert!(!dst.join("写真 (1)").exists(), "複製フォルダを作らない");
}

#[test]
fn resume_offsets_for_skips_the_query_for_small_batches_old_peers_and_dead_links() {
    use std::cell::Cell;
    let small = vec![bulk::OutFile {
        src: PathBuf::from("/tmp/a.bin"),
        name: "a.bin".into(),
        size: 512 * 1024,
        mtime: 0,
        is_dir: false,
    }];
    let called = Cell::new(false);
    let sent = bulk::resume_offsets_for(&small, knit_common::proto::peer_features(18), |_| {
        called.set(true);
        true
    });
    assert_eq!(sent, vec![0]);
    assert!(!called.get(), "1MiB 未満は問い合わせない");

    let big = vec![bulk::OutFile {
        src: PathBuf::from("/tmp/b.bin"),
        name: "b.bin".into(),
        size: 4 * 1024 * 1024,
        mtime: 0,
        is_dir: false,
    }];
    let called = Cell::new(false);
    let sent = bulk::resume_offsets_for(&big, knit_common::proto::peer_features(17), |_| {
        called.set(true);
        true
    });
    assert_eq!(sent, vec![0]);
    assert!(!called.get(), "版 17 以前の相手には問い合わせない");

    // 送信口が閉じている(切断)なら待たずに先頭から
    let sent = bulk::resume_offsets_for(&big, knit_common::proto::peer_features(18), |_| false);
    assert_eq!(sent, vec![0]);
}

#[test]
fn interrupted_nested_receive_removes_directories_it_created() {
    let temp = Temp::new("emptydirs");
    let dst = temp.0.join("received");
    let mut wire = Vec::new();
    let head = r#"{"name":"資料/sub/x.txt","size":10,"mtime":0}"#;
    bulk::write_frame(&mut wire, bulk::FILE_BEGIN, head.as_bytes()).unwrap();
    {
        let mut rx = bulk::Receiver::new(&dst);
        let mut reader = Cursor::new(&wire);
        let mut frame = Vec::new();
        while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
            let _ = rx.feed(kind, &frame);
        }
    }
    assert!(
        !dst.join("資料").exists(),
        "中断した受信で、このバッチが作った空ディレクトリを残さない"
    );
}

#[test]
fn receiver_reports_progress_bytes_while_writing() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let temp = Temp::new("progress");
    let src = temp.0.join("p.bin");
    std::fs::write(&src, vec![1u8; 300 * 1024]).unwrap();
    let entries = bulk::collect(std::slice::from_ref(&src), true, true, false).unwrap();
    let mut wire = Vec::new();
    bulk::send_entries(&mut wire, &entries, false, None, &mut || false, &mut |_, _, _| {}).unwrap();

    static SEEN: AtomicU64 = AtomicU64::new(0);
    let mut rx = bulk::Receiver::new(&temp.0.join("received"))
        .with_rx_progress(|n| {
            SEEN.fetch_max(n, Ordering::Relaxed);
        });
    let mut reader = Cursor::new(&wire);
    let mut frame = Vec::new();
    while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
        let _ = rx.feed(kind, &frame);
    }
    assert_eq!(SEEN.load(Ordering::Relaxed), 300 * 1024, "累計バイトが届く");
}

/// 再開で飛ばした受信済みバイトは進捗の分母から除く。除かないと
/// (送った分) / (全体) で止まり、完了しても 100% にならない
#[test]
fn sender_progress_reaches_100_percent_on_resumed_transfers() {
    let temp = Temp::new("resume-progress");
    let a = temp.0.join("a.bin");
    let b = temp.0.join("b.bin");
    std::fs::write(&a, vec![1u8; 1000]).unwrap();
    std::fs::write(&b, vec![2u8; 2000]).unwrap();
    let entries = bulk::collect(&[a, b], true, true, false).unwrap();
    let mut wire = Vec::new();
    let mut seen = Vec::new();
    bulk::send_entries_from(
        &mut wire,
        &entries,
        &[400, 500],
        false,
        None,
        &mut || false,
        &mut |sent, total, _| seen.push((sent, total)),
    )
    .unwrap();
    // 全体 3000、再開 900、実際に送るのは 2100
    assert!(
        seen.iter().all(|(_, total)| *total == 2100),
        "分母は残り送信量: {seen:?}"
    );
    assert_eq!(seen.last().unwrap(), &(2100, 2100), "完了時に 100% になる");
}

/// send_image は受信側(IMAGE_BEGIN)と同じ上限を超える入力を、フレームを
/// 書く前に InvalidInput で断る
#[test]
fn send_image_rejects_oversize_input() {
    let too_large = vec![0u8; bulk::MAX_IMAGE + 1];
    let mut wire = Vec::new();
    let err = bulk::send_image(&mut wire, &too_large).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(wire.is_empty(), "断ったらフレームを書き始めない");
}

#[test]
fn incomplete_file_reports_failure_without_publishing_its_name() {
    let temp = Temp::new("incomplete");
    let dst = temp.0.join("received");
    let mut rx = bulk::Receiver::new(&dst);
    // 宣言 10 バイトに対し 3 バイトだけで FILE_END
    rx.feed(bulk::FILE_BEGIN, br#"{"name":"cut.bin","size":10}"#);
    rx.feed(bulk::DATA, b"abc");
    rx.feed(bulk::FILE_END, &[]);
    let bulk::Event::Files { paths, failed, .. } =
        rx.feed(bulk::BATCH_END, &[]).expect("event")
    else {
        panic!("files event expected");
    };
    assert!(paths.is_empty(), "未完のファイルを公開しない: {paths:?}");
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(!dst.join("cut.bin").exists());
}

/// 版 15 の空フォルダ再現: 空ディレクトリ入りの一式を送ると、受け側でも
/// 空ディレクトリが同じ相対位置に再現される(消えない)
#[test]
fn empty_folders_roundtrip_as_directories() {
    let temp = Temp::new("emptydirs");
    let root = make_tree(&temp.0);
    // make_tree は「資料フォルダ/empty」(空)を含む
    let entries = bulk::collect(std::slice::from_ref(&root), true, true, true).unwrap();
    assert!(
        entries.iter().any(|e| e.is_dir && e.name.ends_with("/empty")),
        "空フォルダがディレクトリ印付きで列挙される: {entries:#?}"
    );
    let mut wire = Vec::new();
    let report = bulk::send_entries(
        &mut wire,
        &entries,
        false,
        None,
        &mut || false,
        &mut |_, _, _| {},
    )
    .unwrap();
    assert_eq!(report.sent, 5, "ファイル4件+空フォルダ1件: {report:?}");

    let dst = temp.0.join("received");
    let events = deliver(&wire, &dst);
    assert_eq!(events.len(), 1, "完了イベントは1つ: {events:?}");
    let bulk::Event::Files { paths, failed, .. } = &events[0] else {
        panic!("files event expected");
    };
    assert!(failed.is_empty(), "{failed:?}");
    let empty = dst.join("資料フォルダ/empty");
    assert!(empty.is_dir(), "空フォルダがディレクトリとして再現される: {paths:#?}");
}

/// 受信フォルダに同名ファイルが既にある場合の受信: 上書きせず
/// "名前 (n).ext" へ重複を保存する(既存分はそのまま残る)
#[test]
fn existing_file_is_not_overwritten_but_renamed() {
    let temp = Temp::new("existing");
    let src = temp.0.join("data.txt");
    std::fs::write(&src, b"new content").unwrap();
    let entries = bulk::collect(std::slice::from_ref(&src), true, true, false).unwrap();
    let mut wire = Vec::new();
    bulk::send_entries(&mut wire, &entries, false, None, &mut || false, &mut |_, _, _| {}).unwrap();

    let dst = temp.0.join("received");
    std::fs::create_dir_all(&dst).unwrap();
    std::fs::write(dst.join("data.txt"), b"existing content").unwrap();
    let events = deliver(&wire, &dst);
    assert_eq!(events.len(), 1, "完了イベントは1つ: {events:?}");
    let bulk::Event::Files {
        paths,
        failed,
        renamed,
        disposable,
        ..
    } = &events[0]
    else {
        panic!("files event expected");
    };
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(*renamed, 1, "既存ファイルとの同名衝突が報告される");
    assert_eq!(paths.len(), 1);
    assert_eq!(
        disposable, paths,
        "既定の Rename は全て新規の実体=中断時に消してよい"
    );
    // 既存分は保たれ、届いた分は別名で公開される
    assert_eq!(std::fs::read(dst.join("data.txt")).unwrap(), b"existing content");
    assert_eq!(std::fs::read(dst.join("data (1).txt")).unwrap(), b"new content");
}

/// 掴みドラッグ(drag_id 付き)の途中切断: 空フォルダ(版 15)も含めて
/// 受け取った分は Drop の後片付けで消える(受信フォルダに残さない)
#[test]
fn cancelled_drag_removes_received_empty_dirs() {
    let temp = Temp::new("cancelempty");
    let root = make_tree(&temp.0);
    let entries = bulk::collect(std::slice::from_ref(&root), true, true, true).unwrap();
    let mut wire = Vec::new();
    let report = bulk::send_entries(
        &mut wire,
        &entries,
        true,
        Some(777),
        &mut || true, // 最初のチャンクで中止(Interrupted)
        &mut |_, _, _| {},
    );
    // 中止は Err(Interrupted)として返り、書きかけのフレーム列のみが残る
    assert!(report.is_err(), "中止時は Err: {report:?}");

    let dst = temp.0.join("received");
    let mut rx = bulk::Receiver::new(&dst);
    let mut reader = Cursor::new(&wire);
    let mut frame = Vec::new();
    let mut events = Vec::new();
    while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
        if let Some(e) = rx.feed(kind, &frame) {
            events.push(e);
        }
    }
    // drag_id 付きのため Receiver の drop で全て片付く(イベントは出ない)
    assert!(events.is_empty(), "中止時点で完了イベントは出ない: {events:?}");
    drop(rx);
    assert!(
        !dst.join("資料フォルダ").exists(),
        "ドラッグ中止で空フォルダ含め残さない"
    );
}

/// 受信側の件数上限: 0 バイトファイルの連打でも上限(送信側と同じ 512 件)を
/// 越えたら受け付けをやめる(ディスクエントリ・メモリの枯渇を防ぐ)
#[test]
fn file_count_limit_taints_receiver() {
    let temp = Temp::new("countlimit");
    let dst = temp.0.join("received");
    let mut rx = bulk::Receiver::new(&dst);
    let mut events = Vec::new();
    for i in 0..(knit_common::drag::MAX_BATCH_FILES + 3) {
        let head = format!(r#"{{"name":"z{i:03}.bin","size":0,"mtime":0}}"#);
        if let Some(e) = rx.feed(bulk::FILE_BEGIN, head.as_bytes()) {
            events.push(e);
        }
        if let Some(e) = rx.feed(bulk::FILE_END, &[]) {
            events.push(e);
        }
    }
    if let Some(e) = rx.feed(bulk::BATCH_END, &[]) {
        events.push(e);
    }
    let bulk::Event::Files { paths, .. } = &events[0] else {
        panic!("files event expected");
    };
    assert_eq!(
        paths.len(),
        knit_common::drag::MAX_BATCH_FILES,
        "上限ちょうどまで受け付け、以降は打ち切る"
    );
}

/// 相手が指定した異常に大きな mtime で panic しない(checked_add で無視される)
#[test]
fn set_mtime_ignores_absurd_values() {
    let temp = Temp::new("mtime");
    let p = temp.0.join("t.txt");
    std::fs::write(&p, b"x").unwrap();
    // UNIX_EPOCH + u64::MAX 秒はオーバーフローする値
    knit_common::files::set_mtime(&p, u64::MAX);
    knit_common::files::set_mtime(&p, 1_700_000_000);
}

/// 受信側は一時ファイルを閉じる前の fd へ更新日時を設定する(開き直しをやめた)。
/// 閉じた後・リネーム後にも宣言された値が残ることを、固定値で確認する
#[test]
fn receiver_restores_declared_mtime_through_the_open_handle() {
    let temp = Temp::new("mtimefd");
    let dst = temp.0.join("received");
    let mut rx = bulk::Receiver::new(&dst);
    let mtime = 1_700_000_000u64; // 2023-11-14T22:13:20Z
    let data = b"body";
    let head = format!(r#"{{"name":"m.txt","size":{},"mtime":{mtime}}}"#, data.len());
    assert!(rx.feed(bulk::FILE_BEGIN, head.as_bytes()).is_none());
    assert!(rx.feed(bulk::DATA, data).is_none());
    assert!(rx.feed(bulk::FILE_END, &[]).is_none());
    let got = std::fs::metadata(dst.join("m.txt"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert_eq!(got, mtime, "宣言された更新日時が保存後も残る");
    // mtime 未指定(0)のファイルは今の時刻のままにする
    let head0 = format!(r#"{{"name":"n.txt","size":{},"mtime":0}}"#, data.len());
    assert!(rx.feed(bulk::FILE_BEGIN, head0.as_bytes()).is_none());
    assert!(rx.feed(bulk::DATA, data).is_none());
    assert!(rx.feed(bulk::FILE_END, &[]).is_none());
    let now = std::fs::metadata(dst.join("n.txt"))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(now > mtime, "0 のときは現在時刻のまま: {now}");
}

/// 開いている fd 版も異常に大きな値を無視する(panic しない)
#[test]
fn set_mtime_file_ignores_absurd_values() {
    let temp = Temp::new("mtimefd-absurd");
    let p = temp.0.join("t.txt");
    let f = std::fs::File::create(&p).unwrap();
    knit_common::files::set_mtime_file(&f, u64::MAX);
    knit_common::files::set_mtime_file(&f, 0);
    drop(f);
    let got = std::fs::metadata(&p)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(got > 1_700_000_000, "異常値では更新日時を触らない: {got}");
}

/// strict=false の collect: サブフォルダが読み取れないときもバッチ全体を
/// 落とさず、そのフォルダを skipped へ報告する(空フォルダとしても送らない)
#[cfg(unix)]
#[test]
fn collect_with_skips_reports_unreadable_entries() {
    let temp = Temp::new("skips");
    let root = make_tree(&temp.0);
    let sub = root.join("sub");
    std::fs::set_permissions(&sub, <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o000)).unwrap();

    let cr = bulk::collect_with_skips(std::slice::from_ref(&root), false, true, true).unwrap();
    assert!(
        cr.skipped.iter().any(|p| p == &sub),
        "読めないフォルダが skipped に載る: {:?}",
        cr.skipped
    );
    assert!(
        !cr.entries.iter().any(|e| e.name == "資料フォルダ/sub" && e.is_dir),
        "読めなかったフォルダを空フォルダとして送らない: {:?}",
        cr.entries.iter().map(|e| &e.name).collect::<Vec<_>>()
    );
    // 読めた分(a.txt・.hidden・empty)はバッチに残る
    assert!(
        cr.entries.iter().any(|e| e.name.ends_with("a.txt")),
        "他の項目はバッチに残る"
    );
    // strict=true(掴みドラッグ)は予告と一致させるためエラー
    assert!(bulk::collect(std::slice::from_ref(&root), true, true, true).is_err());
    // 後片付けできるように権限を戻す
    std::fs::set_permissions(&sub, <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755)).unwrap();
}

/// symlink を含む選択: リンクは辿らず skipped へ報告する。strict=true
///(掴みドラッグ経路)でもバッチを止めずに積むため、「送ったはずの項目が
/// 黙って欠ける」を通知で検出できる
#[cfg(unix)]
#[test]
fn collect_reports_symlinks_as_skipped_even_in_strict_mode() {
    let temp = Temp::new("symlink");
    let root = make_tree(&temp.0);
    std::os::unix::fs::symlink("a.txt", root.join("link-to-a")).unwrap();

    // strict=true(掴みドラッグ)でもリンクはエラーにせず skipped へ積む
    let cr = bulk::collect_with_skips(std::slice::from_ref(&root), true, true, true).unwrap();
    assert!(
        cr.skipped
            .iter()
            .any(|p| p.file_name().is_some_and(|n| n == "link-to-a")),
        "symlink が skipped に載る: {:?}",
        cr.skipped
    );
    assert!(
        !cr.entries.iter().any(|e| e.name.ends_with("link-to-a")),
        "symlink を実体として送らない: {:?}",
        cr.entries.iter().map(|e| &e.name).collect::<Vec<_>>()
    );
    // リンク以外は通常どおり展開される(件数の整合は壊れない)
    assert!(
        cr.entries.iter().any(|e| e.name.ends_with("a.txt")),
        "リンク以外の項目はバッチに残る"
    );
    // strict=false(⌘C 経路)でも同じ扱い
    let cr = bulk::collect_with_skips(std::slice::from_ref(&root), false, true, true).unwrap();
    assert!(
        cr.skipped
            .iter()
            .any(|p| p.file_name().is_some_and(|n| n == "link-to-a")),
        "strict=false でも symlink は skipped に載る: {:?}",
        cr.skipped
    );
}

/// バッチの途中で切断(Receiver の Drop)したとき、保存済み件数の部分報告が
/// フックへ届く(ドラッグ以外の経路。⌘C 送信中の切断・中止で「一部だけ届いた」
/// 状態が通知なしで残るのを防ぐ)
#[test]
fn interruption_reports_saved_count_via_hook() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SAVED: AtomicUsize = AtomicUsize::new(usize::MAX);
    let temp = Temp::new("partial");
    let dst = temp.0.join("received");
    let mut wire = Vec::new();
    // 1 件目は FILE_END まで完了(保存済みになる)
    bulk::write_frame(&mut wire, bulk::FILE_BEGIN, br#"{"name":"a.txt","size":3}"#).unwrap();
    bulk::write_frame(&mut wire, bulk::DATA, b"one").unwrap();
    bulk::write_frame(&mut wire, bulk::FILE_END, &[]).unwrap();
    // 2 件目は FILE_BEGIN の直後に切断した体(BATCH_END は来ない)
    bulk::write_frame(&mut wire, bulk::FILE_BEGIN, br#"{"name":"b.txt","size":3}"#).unwrap();
    {
        let mut rx = bulk::Receiver::new(&dst).with_interrupted_report(|e| {
            if let bulk::Event::Interrupted { saved } = e {
                SAVED.store(saved, Ordering::Relaxed);
            }
        });
        let mut reader = Cursor::new(&wire);
        let mut frame = Vec::new();
        while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
            let _ = rx.feed(kind, &frame);
        }
    } // ここで Drop → 保存済み件数の部分報告
    assert_eq!(
        SAVED.load(Ordering::Relaxed),
        1,
        "保存済み 1 件の部分報告が出る"
    );
    assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"one", "完了済み分は保持される");
    assert!(!dst.join("b.txt").exists(), "書きかけの分は残らない");
}

/// ドラッグ経路(drag_id 付き)の中断は全削除が保証されているため、
/// 部分報告(Interrupted)を出さない
#[test]
fn cancelled_drag_does_not_report_partial_save() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SAVED: AtomicUsize = AtomicUsize::new(usize::MAX);
    let temp = Temp::new("partialdrag");
    let dst = temp.0.join("received");
    let mut wire = Vec::new();
    bulk::write_frame(&mut wire, bulk::DROP_ID_BEGIN, &777u64.to_le_bytes()).unwrap();
    bulk::write_frame(&mut wire, bulk::FILE_BEGIN, br#"{"name":"a.txt","size":3}"#).unwrap();
    bulk::write_frame(&mut wire, bulk::DATA, b"one").unwrap();
    bulk::write_frame(&mut wire, bulk::FILE_END, &[]).unwrap();
    {
        let mut rx = bulk::Receiver::new(&dst).with_interrupted_report(|e| {
            if let bulk::Event::Interrupted { saved } = e {
                SAVED.store(saved, Ordering::Relaxed);
            }
        });
        let mut reader = Cursor::new(&wire);
        let mut frame = Vec::new();
        while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
            let _ = rx.feed(kind, &frame);
        }
    }
    assert_eq!(
        SAVED.load(Ordering::Relaxed),
        usize::MAX,
        "ドラッグ中止は全削除のため部分報告を出さない"
    );
    assert!(!dst.join("a.txt").exists(), "ドラッグ中止の実体は残さない");
}

/// 件数上限超過のエラーメッセージに実際の件数と上限が載る(通知の
/// 「展開後 N 件以上(上限 512 件)」の材料)
#[test]
fn collect_error_message_carries_actual_count_and_limit() {
    let dir = std::env::temp_dir().join(format!(
        "knit-limit-msg-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..=(knit_common::drag::MAX_BATCH_FILES) {
        std::fs::write(dir.join(format!("f{i:03}.txt")), b"x").unwrap();
    }
    let e = bulk::collect(&[dir.clone()], true, true, false).unwrap_err();
    let msg = e.to_string();
    assert!(
        msg.contains(&format!(
            "(limit {})",
            knit_common::drag::MAX_BATCH_FILES
        )),
        "メッセージに上限が載る: {msg}"
    );
    assert!(
        msg.contains(&format!(
            ": {} ",
            knit_common::drag::MAX_BATCH_FILES + 1
        )),
        "メッセージに検出時点の実際の件数が載る: {msg}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 深い日本語フォルダの rel は UTF-16 units 上限(1000)まで通る。旧判定
/// (バイト数 480)では日本語 160 文字=480 バイトで以降全ファイルが拒否されて
/// いたため、それを超える深い階層が collect で列挙されることを確認する
///(超過分を skipped へ回す分岐は、macOS の PATH_MAX(1024 バイト)では
/// UTF-16 1000 units 超えの実パスを作れないため、受信側の文言試験で代替する)
#[test]
fn collect_accepts_deep_japanese_paths_beyond_the_old_byte_limit() {
    let temp = Temp::new("longrel");
    // "あ"*80(240 バイト・80 units)× 3 階層 = rel 728 バイト・242 units。
    // 旧判定(name.len() > 480)では 2 階層目の時点で拒否されていた深さ
    let root = temp.0.join("深い日本語フォルダ");
    let seg = "あ".repeat(80);
    let deep = root.join(&seg).join(&seg).join(&seg);
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("f.txt"), b"x").unwrap();

    let cr = bulk::collect_with_skips(std::slice::from_ref(&root), false, true, false).unwrap();
    assert!(
        cr.skipped.is_empty(),
        "旧バイト上限超過でも新 units 上限内なら拒否しない: {:?}",
        cr.skipped
    );
    assert_eq!(
        cr.entries.len(),
        1,
        "最深部のファイルが列挙される: {:?}",
        cr.entries.iter().map(|e| &e.name).collect::<Vec<_>>()
    );
    let rel = &cr.entries[0].name;
    assert!(
        knit_common::files::utf16_len(rel) > 480 / 3,
        "旧判定(480 バイト≈日本語 160 文字)を超える rel であること: {rel:?}"
    );
    assert!(
        knit_common::files::utf16_len(rel) <= knit_common::files::MAX_REL_UNITS,
        "新上限(UTF-16 units)には収まっていること"
    );
}

/// 受信側で rel が長すぎる場合の失敗理由は「長すぎる」である(旧: 正当な長い
/// 名前が一律「無効なファイル名」で案内されていた)。送信側で事前チェック
/// しているため通常届かないが、旧版送信側との混在で届き得る
#[test]
fn receiver_reports_overlong_names_as_too_long() {
    let temp = Temp::new("longname");
    let dst = temp.0.join("received");
    let mut rx = bulk::Receiver::new(&dst);
    let over = "あ".repeat(knit_common::files::MAX_REL_UNITS + 1);
    let head = serde_json::json!({ "name": over, "size": 1 }).to_string();
    rx.feed(bulk::FILE_BEGIN, head.as_bytes());
    rx.feed(bulk::DATA, b"z");
    rx.feed(bulk::FILE_END, &[]);
    let bulk::Event::Files { failed, .. } = rx.feed(bulk::BATCH_END, &[]).expect("event") else {
        panic!("files event expected");
    };
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(
        failed[0].1.contains("長すぎる"),
        "理由は長すぎること: {}",
        failed[0].1
    );
    // 不正だが短い名前(空コンポーネント)は従来どおり「無効なファイル名」。
    // 注記: ".." 遷移は sanitize がコンポーネントを無害化して通す設計のため
    // ここでは空コンポーネントで「短い不正名」の文言を確認する
    let mut rx = bulk::Receiver::new(&dst);
    rx.feed(bulk::FILE_BEGIN, br#"{"name":"a//b.txt","size":1}"#);
    rx.feed(bulk::DATA, b"z");
    rx.feed(bulk::FILE_END, &[]);
    let bulk::Event::Files { failed, .. } = rx.feed(bulk::BATCH_END, &[]).expect("event") else {
        panic!("files event expected");
    };
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(
        failed[0].1.contains("無効なファイル名"),
        "短い不正名は従来文言: {}",
        failed[0].1
    );
}

/// 遅延提供(版 17)の目録: 名前・サイズ・種別だけを先に渡す。
/// **中身を読まずに作れる**こと(送信前にディスクを舐めない)が要点
#[test]
fn manifest_carries_names_sizes_and_kinds_without_reading_contents() {
    use knit_common::bulk::OutFile;
    let entries = vec![
        OutFile {
            src: std::path::PathBuf::from("/tmp/a.txt"),
            name: "資料/a.txt".to_string(),
            size: 1234,
            mtime: 1_700_000_000,
            is_dir: false,
        },
        OutFile {
            src: std::path::PathBuf::from("/tmp/empty"),
            name: "資料/空".to_string(),
            size: 0,
            mtime: 0,
            is_dir: true,
        },
    ];
    let m = knit_common::bulk::manifest_of(&entries);
    assert_eq!(m.len(), 2);
    assert_eq!(m[0].rel, "資料/a.txt", "名前はそのまま");
    assert_eq!((m[0].size, m[0].kind), (1234, 0), "ファイルは種別 0");
    assert_eq!((m[1].size, m[1].kind), (0, 1), "フォルダは種別 1");
    // 空でも壊れない
    assert!(knit_common::bulk::manifest_of(&[]).is_empty());
}

// ---------- 中断時の後片付けは「このバッチが作った物」だけ(C2) ----------

/// Overwrite で元からあったフォルダと同じ名前を受けた場合、ドラッグ中断の
/// 後片付けで既存フォルダを巻き込まない(旧実装は remove_dir_all で中身ごと
/// 消していた)。disposable に入れないことが要点
#[test]
fn cancelled_drag_keeps_a_preexisting_folder_and_its_contents() {
    let temp = Temp::new("cancel-overwrite-dir");
    let dst = temp.0.join("received");
    std::fs::create_dir_all(dst.join("写真")).unwrap();
    std::fs::write(dst.join("写真/keep.txt"), b"keep").unwrap();
    let mut wire = Vec::new();
    bulk::write_frame(&mut wire, bulk::DROP_ID_BEGIN, &99u64.to_le_bytes()).unwrap();
    // 既存フォルダと同じ名前の空フォルダを受信する(Overwrite で再利用)
    bulk::write_frame(
        &mut wire,
        bulk::FILE_BEGIN,
        r#"{"name":"写真","size":0,"mtime":0,"dir":1}"#.as_bytes(),
    )
    .unwrap();
    {
        let mut rx = bulk::Receiver::new(&dst)
            .with_collision(knit_common::files::Collision::Overwrite);
        let mut reader = Cursor::new(&wire);
        let mut frame = Vec::new();
        while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
            let _ = rx.feed(kind, &frame);
        }
    } // Drop = ドラッグ中断の後片付け
    assert!(dst.join("写真").is_dir(), "元からあったフォルダを消さない");
    assert_eq!(
        std::fs::read(dst.join("写真/keep.txt")).unwrap(),
        b"keep",
        "フォルダの中身も残る"
    );
}

/// Overwrite で既存ファイルを置き換えた後、BATCH_END を迎えずに中断しても、
/// 受信した実体(元のパスを再利用している)は残す
#[test]
fn interrupted_drag_keeps_an_overwritten_file() {
    use blake2::{Blake2s256, Digest};
    let temp = Temp::new("cancel-overwrite-file");
    let dst = temp.0.join("received");
    std::fs::write(dst.join("同名.txt"), b"old").unwrap();
    let body = b"new";
    let mut wire = Vec::new();
    bulk::write_frame(&mut wire, bulk::DROP_ID_BEGIN, &55u64.to_le_bytes()).unwrap();
    bulk::write_frame(
        &mut wire,
        bulk::FILE_BEGIN,
        format!(r#"{{"name":"同名.txt","size":{},"mtime":0}}"#, body.len()).as_bytes(),
    )
    .unwrap();
    bulk::write_frame(&mut wire, bulk::DATA, body).unwrap();
    let digest = Blake2s256::digest(body);
    bulk::write_frame(&mut wire, bulk::FILE_END, &digest[..]).unwrap();
    {
        let mut rx = bulk::Receiver::new(&dst)
            .with_collision(knit_common::files::Collision::Overwrite);
        let mut reader = Cursor::new(&wire);
        let mut frame = Vec::new();
        while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
            let _ = rx.feed(kind, &frame);
        }
        // 完了イベントの disposable には入らない(元からあったパスの再利用)
        // ことを、BATCH_END を挟まないこの経路では実体の残存で確認する
    } // Drop
    assert_eq!(
        std::fs::read(dst.join("同名.txt")).unwrap(),
        b"new",
        "置き換えた実体を中断で消さない(disposable に含まれない)"
    );
}

/// ドラッグ中断では、公開済みの実体(disposable)を消した後、このバッチが
/// 作った空ディレクトリも片付ける(旧挙動の維持)。paths に消えた実体を
/// 残したままだと、cleanup_created_dirs が「公開物の親」と誤認して残す
#[test]
fn cancelled_drag_removes_dirs_it_created_after_a_published_file() {
    let temp = Temp::new("cancel-published");
    let root = temp.0.join("資料");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("sub/x.txt"), b"x").unwrap();
    std::fs::write(root.join("sub/y.txt"), b"y").unwrap();
    let entries = bulk::collect(std::slice::from_ref(&root), true, true, true).unwrap();
    let mut wire = Vec::new();
    let mut calls = 0u32;
    let report = bulk::send_entries(
        &mut wire,
        &entries,
        true,
        Some(31),
        &mut || {
            calls += 1;
            // 1 件目は完了させ、2 件目の手前で中止する
            calls > 2
        },
        &mut |_, _, _| {},
    );
    assert!(report.is_err(), "中止は Err: {report:?}");
    let dst = temp.0.join("received");
    {
        let mut rx = bulk::Receiver::new(&dst);
        let mut reader = Cursor::new(&wire);
        let mut frame = Vec::new();
        while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
            let _ = rx.feed(kind, &frame);
        }
    } // Drop
    assert!(
        !dst.join("資料").exists(),
        "このバッチが作ったディレクトリを残さない"
    );
}

// ---------- フレーム上限と中止通知の分割(C3) ----------

/// MAX_FRAME を超えるフレームは長さヘッダを書く前に InvalidInput で断る
/// (受信側は上限超過を不正として経路を切るため、送れてしまうと噛み合わない)
#[test]
fn oversized_frames_are_rejected_before_writing() {
    let mut wire = Vec::new();
    let body = vec![0u8; bulk::MAX_FRAME + 1];
    let err = bulk::write_frame(&mut wire, bulk::DATA, &body).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(wire.is_empty(), "断ったらヘッダも書かない");
    // 上限ちょうどは通る
    let mut ok = Vec::new();
    bulk::write_frame(&mut ok, bulk::DATA, &vec![0u8; bulk::MAX_FRAME]).unwrap();
    assert_eq!(ok.len(), 5 + bulk::MAX_FRAME, "ヘッダ5バイト+本体");
}

/// 中止通知(RESUME_DROP)が MAX_FRAME を超える一覧でも、収まる複数フレームへ
/// 分割して全件を伝える(分割しても受信側は冪等に部分を捨てられる)
#[test]
fn resume_drop_is_split_into_frames_within_the_limit() {
    let long = "a".repeat(4000);
    let entries: Vec<bulk::OutFile> = (0..300)
        .map(|i| bulk::OutFile {
            src: PathBuf::from("/tmp/not-read.bin"),
            name: format!("{i:04}-{long}.bin"),
            size: 1,
            mtime: 0,
            is_dir: false,
        })
        .collect();
    let offsets = vec![0u64; entries.len()];
    let mut wire = Vec::new();
    let _ = bulk::send_entries_from(
        &mut wire,
        &entries,
        &offsets,
        false,
        None,
        &mut || true, // 最初の周回で中止
        &mut |_, _, _| {},
    );
    let mut reader = Cursor::new(&wire);
    let mut frame = Vec::new();
    let mut frames = 0usize;
    let mut seen = 0usize;
    while let Ok(kind) = bulk::read_frame(&mut reader, &mut frame) {
        assert!(frame.len() <= bulk::MAX_FRAME, "1 フレームは上限以内");
        if kind == bulk::RESUME_DROP {
            frames += 1;
            let items: Vec<knit_common::proto::ResumeItem> =
                serde_json::from_slice(&frame).expect("各フレームは完全な JSON 配列");
            seen += items.len();
        }
    }
    assert!(frames >= 2, "上限を超える一覧は分割する: {frames}");
    assert_eq!(seen, entries.len(), "全件がどれかのフレームに入る");
}

// ---------- 再開位置の照合は無害化後の名前で行う(C4) ----------

/// 受信側は ':' を '_' に無害化して部分を保存する。送信側から来る生の rel で
/// 引くと、そのファイルだけ毎回先頭からやり直しになっていた
#[test]
fn resume_positions_look_up_the_partial_by_sanitized_name() {
    let temp = Temp::new("resume-sanitize");
    let dir = temp.0.join("received");
    let tmp = temp.0.join("held.part");
    std::fs::write(&tmp, b"0123456789").unwrap();
    // 受信側が保存する無害化後の名前(コロンは全 OS で '_' へ置換される)
    let stored = "レポート_2026.txt";
    assert_eq!(
        knit_common::files::sanitize_rel("レポート:2026.txt").as_deref(),
        Some(stored)
    );
    knit_common::files::retain_partial(&dir, stored, 100, 5, &tmp).unwrap();
    // 送信側の通知・問い合わせは生の名前のまま
    let items = vec![knit_common::proto::ResumeItem {
        rel: "レポート:2026.txt".into(),
        size: 100,
        mtime: 5,
    }];
    let positions = bulk::resume_positions(&dir, &items);
    assert_eq!(positions.len(), 1, "無害化後の名前でも部分を見つける");
    assert_eq!(
        positions[0].rel, "レポート:2026.txt",
        "応答の rel は送信側の照合キーなので生のまま"
    );
    assert_eq!(positions[0].offset, 10);
    // 無害化で名前が変わる別の文字でも同じ
    let tmp2 = temp.0.join("held2.part");
    std::fs::write(&tmp2, b"abcd").unwrap();
    knit_common::files::retain_partial(&dir, "a_b.txt", 100, 0, &tmp2).unwrap();
    let q = vec![knit_common::proto::ResumeItem {
        rel: "a?b.txt".into(),
        size: 100,
        mtime: 0,
    }];
    assert_eq!(bulk::resume_positions(&dir, &q)[0].offset, 4);
}
