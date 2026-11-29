//! クリップボード同期(win → mac)の読み取り計画。
//! sync_clipboard_to_mac の判定部を Win32 に触れない純粋な関数として切り出す。
//! 「クリップボードを開けられなかった(他プロセス占有中)」と「開けたが対応
//! する形式が無い」を区別するのが目的。占有中は同期済みの印を戻して次の
//! 画面切替で再試行し、欠落はその回で消費してよい。

/// 1 形式の読み取り結果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipRead<T> {
    /// クリップボードを開け、その形式を取得できた
    Got(T),
    /// クリップボードを開けたが、その形式は載っていなかった
    Missing,
    /// クリップボード自体を開けられなかった(他プロセス占有中)
    Busy,
}

/// 同期 1 回の計画。Text/Image/Files は送る内容、Retry は占有中での保留
/// (印を戻して次の同期で再試行)、None は対応形式なし(その回で消費)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipPlan {
    Text(String),
    Image(Vec<u8>),
    Files(Vec<String>),
    Retry,
    None,
}

/// 読み順と優先度(旧実装と同じ): テキストを最優先で読み、無ければ画像、
/// 画像がある時はファイル参照(CF_HDROP)を画像より優先する。読みは必要に
/// なってから行う(テキストが載っていれば画像・ファイルは開きに行かない)
pub fn plan_clipboard_sync<TText, TDib, TFiles>(text: TText, dib: TDib, files: TFiles) -> ClipPlan
where
    TText: FnOnce() -> ClipRead<String>,
    TDib: FnOnce() -> ClipRead<Vec<u8>>,
    TFiles: FnOnce() -> ClipRead<Vec<String>>,
{
    match text() {
        ClipRead::Got(t) => return ClipPlan::Text(t),
        // 占有中はその後の読みも行わず保留。部分読みのまま送ると優先度
        // (テキスト > ファイル > 画像)が崩れ、消費した seq で他の形式を
        // 永久に取りこぼすため
        ClipRead::Busy => return ClipPlan::Retry,
        ClipRead::Missing => {}
    }
    match dib() {
        ClipRead::Got(d) => {
            return match files() {
                ClipRead::Got(f) => ClipPlan::Files(f),
                ClipRead::Busy => ClipPlan::Retry,
                ClipRead::Missing => ClipPlan::Image(d),
            };
        }
        ClipRead::Busy => return ClipPlan::Retry,
        ClipRead::Missing => {}
    }
    match files() {
        ClipRead::Got(f) => ClipPlan::Files(f),
        ClipRead::Busy => ClipPlan::Retry,
        ClipRead::Missing => ClipPlan::None,
    }
}

/// 世代(クリップボードシーケンス番号)確認の結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenCheck {
    /// 予約時から観測時まで世代が変わっていない。読み取った内容を使ってよい
    Stable,
    /// 世代が変わった、または seq が 0 で取得不能。読み取った内容は一切使わず
    /// 破棄して送らない(印を戻して次の同期で再試行する)
    Discard,
}

/// 予約時のシーケンス番号(切替検出時に確定した値)と観測時点のそれを照合する。
/// GetClipboardSequenceNumber は取得に失敗すると 0 を返すため、予約値・観測値の
/// どちらかが 0 のときも「世代を保証できない」として破棄する
pub fn check_clipboard_generation(reserved: u32, observed: u32) -> GenCheck {
    if reserved == 0 || observed == 0 || observed != reserved {
        GenCheck::Discard
    } else {
        GenCheck::Stable
    }
}

/// 確認の前後 2 点(秘匿確認の直前と読み取り完了の直後)をまとめて検査する。
/// before が予約値と不一致、after が 0 または before と不一致のいずれかで
/// 破棄。秘匿判定の後に内容が差し替わっていても本文を使わないための判定
pub fn check_clipboard_generation_span(reserved: u32, before: u32, after: u32) -> GenCheck {
    if check_clipboard_generation(reserved, before) == GenCheck::Discard {
        return GenCheck::Discard;
    }
    check_clipboard_generation(before, after)
}

/// 結線の結果(世代確認の合否と、送ってよい計画の区別)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipOutcome {
    /// 世代が保証され、送ってよい計画が得られた(ClipPlan::Retry/None を含む)
    Plan(ClipPlan),
    /// 秘匿指定のコピー(監視除外の登録形式あり)のため送らない
    Excluded,
    /// 確認の直前で世代が変わっていた(読み取り自体を行わない)
    DiscardBeforeRead,
    /// 読み取りの完了直後に世代が変わっていた(読んだ内容を一切使わない)
    DiscardAfterRead,
}

/// 同期 1 回の結線(世代確認 → 秘匿指定 → 読み取り計画 → 世代確認)を 1 つの
/// 純粋な関数へまとめたもの。本番(knit-win の sync_clipboard_to_mac)はこの
/// 関数 1 回の呼び出しで判定し、呼び出し側で個別の検査を並べない(検査の
/// 順序の保証をここに集める)。世代の観測・秘匿指定・各形式の読み取りを
/// クロージャで受けるため、実クリップボード無しで振る舞いを検査できる
pub fn guarded_clipboard_sync<TSeq, TExcluded, TText, TDib, TFiles>(
    reserved: u32,
    mut seq: TSeq,
    excluded: TExcluded,
    text: TText,
    dib: TDib,
    files: TFiles,
) -> ClipOutcome
where
    TSeq: FnMut() -> u32,
    TExcluded: FnOnce() -> bool,
    TText: FnOnce() -> ClipRead<String>,
    TDib: FnOnce() -> ClipRead<Vec<u8>>,
    TFiles: FnOnce() -> ClipRead<Vec<String>>,
{
    // (1) 秘匿判定の直前に世代を観測する。予約値が 0(取得失敗)・観測値が 0・
    // 不一致のいずれかなら、以降の秘匿確認も読み取りも別世代の内容に対して
    // 行われるため一切行わない
    let before = seq();
    if check_clipboard_generation(reserved, before) == GenCheck::Discard {
        return ClipOutcome::DiscardBeforeRead;
    }
    // (2) 秘匿指定(監視除外の登録形式あり)は読み取りの前で弾く
    if excluded() {
        return ClipOutcome::Excluded;
    }
    // (3) 読み取り(テキスト → 画像 → ファイル。占有中は Retry)
    let plan = plan_clipboard_sync(text, dib, files);
    // (4) 読み取り完了直後にも世代を観測する。秘匿判定以降に差し替わっていた
    // 場合は、読めた内容を 1 バイトも返さず破棄する(再試行扱いは呼び出し側)
    let after = seq();
    if check_clipboard_generation(before, after) == GenCheck::Discard {
        return ClipOutcome::DiscardAfterRead;
    }
    ClipOutcome::Plan(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回帰: 全形式の読み取りが OpenClipboard 失敗(占有中)でも seq を消費せず
    /// Retry(次の同期での再試行)になる。占有を欠落と同一視して同期済み印を
    /// 進めると、次の切替でも再送できなくなる
    #[test]
    fn busy_everywhere_is_retry_not_consumed() {
        let plan = plan_clipboard_sync(|| ClipRead::Busy, || ClipRead::Busy, || ClipRead::Busy);
        assert_eq!(plan, ClipPlan::Retry);
    }

    /// テキストの読み取りが占有中なら、画像・ファイルは開きに行かず Retry
    #[test]
    fn busy_text_retries_without_reading_rest() {
        let plan = plan_clipboard_sync(
            || ClipRead::Busy,
            || panic!("テキストが読めないのに画像を読みに行ってはいけない"),
            || panic!("テキストが読めないのにファイルを読みに行ってはいけない"),
        );
        assert_eq!(plan, ClipPlan::Retry);
    }

    /// 画像の読み取りが占有中ならファイルは読みに行かず Retry
    #[test]
    fn busy_dib_retries_without_reading_files() {
        let plan = plan_clipboard_sync(
            || ClipRead::Missing,
            || ClipRead::Busy,
            || panic!("画像が読めないのにファイルを読みに行ってはいけない"),
        );
        assert_eq!(plan, ClipPlan::Retry);
    }

    /// 回帰: 画像は読めたがファイル参照の読み取りが占有中の場合も画像だけを
    /// 送って seq を消費しない。消費すると同じコピーの CF_HDROP を次の切替
    /// でも取りこぼしたままになる
    #[test]
    fn busy_files_with_image_retries_instead_of_sending_image() {
        let plan = plan_clipboard_sync(
            || ClipRead::Missing,
            || ClipRead::Got(vec![1, 2, 3]),
            || ClipRead::Busy,
        );
        assert_eq!(plan, ClipPlan::Retry);
    }

    /// テキスト・画像とも無くファイル参照の読み取りだけが占有中の場合も
    /// Retry。占有を欠落と同一視して同期済み印を進めると、そのコピーの
    /// CF_HDROP を次の切替で取りこぼしたままになる
    #[test]
    fn busy_files_with_nothing_else_retries() {
        let plan = plan_clipboard_sync(
            || ClipRead::Missing,
            || ClipRead::Missing,
            || ClipRead::Busy,
        );
        assert_eq!(plan, ClipPlan::Retry);
    }

    /// 欠落(開けたが対応形式が無い)は従来どおりその回で消費してよい。
    /// これを Retry にすると空クリップボードで再試行が繰り返される
    #[test]
    fn missing_everywhere_is_consumed() {
        let plan = plan_clipboard_sync(
            || ClipRead::Missing,
            || ClipRead::Missing,
            || ClipRead::Missing,
        );
        assert_eq!(plan, ClipPlan::None);
    }

    /// テキストが載っていれば最優先で Text。画像・ファイルは開きに行かない。
    /// 空テキストも Text として返し、送るかの判断は呼び出し側が既存どおり
    /// 行う(ここでは送信・判定を含まない)
    #[test]
    fn text_wins_and_skips_other_reads() {
        let plan = plan_clipboard_sync(
            || ClipRead::Got("hi".to_string()),
            || panic!("テキストがあるのに画像を読みに行ってはいけない"),
            || panic!("テキストがあるのにファイルを読みに行ってはいけない"),
        );
        assert_eq!(plan, ClipPlan::Text("hi".to_string()));
        let empty = plan_clipboard_sync(|| ClipRead::Got(String::new()), || panic!(), || panic!());
        assert_eq!(empty, ClipPlan::Text(String::new()));
    }

    /// 画像とファイル参照の両方が載っているコピーではファイル参照を優先する
    /// (Mac 側の text → files → image と対称)
    #[test]
    fn files_take_priority_over_image() {
        let plan = plan_clipboard_sync(
            || ClipRead::Missing,
            || ClipRead::Got(vec![9]),
            || ClipRead::Got(vec!["C:\\a.txt".to_string()]),
        );
        assert_eq!(plan, ClipPlan::Files(vec!["C:\\a.txt".to_string()]));
    }

    /// 画像のみ
    #[test]
    fn image_when_only_dib_present() {
        let plan = plan_clipboard_sync(
            || ClipRead::Missing,
            || ClipRead::Got(vec![7, 8]),
            || ClipRead::Missing,
        );
        assert_eq!(plan, ClipPlan::Image(vec![7, 8]));
    }

    /// ファイル参照のみ
    #[test]
    fn files_when_only_hdrop_present() {
        let plan = plan_clipboard_sync(
            || ClipRead::Missing,
            || ClipRead::Missing,
            || ClipRead::Got(vec!["C:\\b.txt".to_string()]),
        );
        assert_eq!(plan, ClipPlan::Files(vec!["C:\\b.txt".to_string()]));
    }

    // ---- 世代確認(クリップボードシーケンス番号) ----

    /// 予約 seq が 0(シーケンス番号を取得できなかった)なら観測値に関わらず
    /// 破棄。0 のまま同期すると別世代の内容を送る恐れがある
    #[test]
    fn generation_reserved_zero_discards() {
        assert_eq!(check_clipboard_generation(0, 0), GenCheck::Discard);
        assert_eq!(check_clipboard_generation(0, 42), GenCheck::Discard);
    }

    /// 観測 seq が 0(取得失敗)なら破棄。世代を保証できないため読んだ内容は
    /// 一切使わない
    #[test]
    fn generation_observed_zero_discards() {
        assert_eq!(check_clipboard_generation(42, 0), GenCheck::Discard);
    }

    /// 確認(秘匿確認)の直前で既に世代が変わっていれば破棄。
    /// 切替検出の予約から確認までの隙間に他プロセスが上書きした場合、
    /// その後の秘匿確認・読み取りは別世代の内容に対して行われるため中止する
    #[test]
    fn generation_changed_before_verify_discards() {
        assert_eq!(check_clipboard_generation(42, 43), GenCheck::Discard);
    }

    /// 一致していれば読んだ内容を使ってよい
    #[test]
    fn generation_match_is_stable() {
        assert_eq!(check_clipboard_generation(42, 42), GenCheck::Stable);
    }

    /// 予約時と一致して確認できても、読み取り完了までに変わっていれば破棄。
    /// 秘匿判定の後に内容が差し替わった場合、読めた本文を絶対に送らない
    #[test]
    fn generation_changed_after_read_discards() {
        // 秘匿確認直前: 一致して通過
        assert_eq!(check_clipboard_generation(42, 42), GenCheck::Stable);
        // 読み取り完了直後: before(=42) に対し 43 へ変化していたら破棄
        assert_eq!(check_clipboard_generation(42, 43), GenCheck::Discard);
    }

    /// 前後 2 点(秘匿確認直前と読み取り完了直後)をまとめた検査。
    /// 予約 seq が 0、確認前に不一致、読み取り中に変化、どこかで 0 の
    /// いずれも破棄で、全点一致のときだけ Stable
    #[test]
    fn generation_span_checks_both_points() {
        assert_eq!(
            check_clipboard_generation_span(42, 42, 42),
            GenCheck::Stable
        );
        // 確認前に変化
        assert_eq!(
            check_clipboard_generation_span(42, 43, 43),
            GenCheck::Discard
        );
        // 読み取り中に変化(秘匿判定後の差し替え)
        assert_eq!(
            check_clipboard_generation_span(42, 42, 44),
            GenCheck::Discard
        );
        // 予約 seq が 0
        assert_eq!(check_clipboard_generation_span(0, 0, 0), GenCheck::Discard);
        // 読み取り後に取得不能(0)
        assert_eq!(
            check_clipboard_generation_span(42, 42, 0),
            GenCheck::Discard
        );
    }

    // ---- 結線(世代確認 + 秘匿指定 + 読み取り計画を 1 つの本番関数へまとめた経路) ----

    /// 回帰: 秘匿確認を通った後に世代が変わっていたら、読めたテキストを
    /// 返してはいけない。秘匿判定後の差し替えで本文が相手へ流れるのを防ぐ
    #[test]
    fn guard_discards_data_when_generation_changed_after_verify() {
        let mut calls = 0u32;
        let out = guarded_clipboard_sync(
            42,
            || {
                calls += 1;
                if calls == 1 {
                    42 // 秘匿確認の直前: 予約と一致
                } else {
                    43 // 読み取り完了の直後: 変わっている
                }
            },
            || false,
            || ClipRead::Got("本文".to_string()),
            || panic!("テキストが読めたのに画像を読みに行ってはいけない"),
            || panic!("テキストが読めたのにファイルを読みに行ってはいけない"),
        );
        assert_eq!(out, ClipOutcome::DiscardAfterRead);
    }

    /// 回帰: 確認の直前で既に予約 seq と変わっていれば、秘匿確認も読み取りも
    /// 行わない(別世代の内容に対する判定・読み取りの防止)
    #[test]
    fn guard_discards_before_verify_without_reading() {
        let out = guarded_clipboard_sync(
            42,
            || 43, // 予約から確認までの隙間で更新済み
            || panic!("世代が変わっているのに秘匿確認を行ってはいけない"),
            || panic!("世代が変わっているのに読みに行ってはいけない"),
            || panic!(),
            || panic!(),
        );
        assert_eq!(out, ClipOutcome::DiscardBeforeRead);
    }

    /// 世代が全点一致する通常のコピーは読んだ内容をそのまま返す。
    /// 世代の観測は秘匿確認の直前と読み取り完了の直後の 2 回だけ
    #[test]
    fn guard_stable_generation_returns_content() {
        let mut calls = 0u32;
        let out = guarded_clipboard_sync(
            42,
            || {
                calls += 1;
                42
            },
            || false,
            || ClipRead::Got("hello".to_string()),
            || panic!("テキストが読めたのに画像を読みに行ってはいけない"),
            || panic!("テキストが読めたのにファイルを読みに行ってはいけない"),
        );
        assert_eq!(out, ClipOutcome::Plan(ClipPlan::Text("hello".to_string())));
        assert_eq!(calls, 2);
        // 画像のみのコピーも同様に内容を返す
        let out = guarded_clipboard_sync(
            42,
            || 42,
            || false,
            || ClipRead::Missing,
            || ClipRead::Got(vec![7, 8]),
            || ClipRead::Missing,
        );
        assert_eq!(out, ClipOutcome::Plan(ClipPlan::Image(vec![7, 8])));
    }

    /// 回帰: 読み取りが他プロセス占有中なら、世代が合っていても Retry を
    /// 返す(印を戻すかどうかの判断は呼び出し側の CAS 保持)。テキストの
    /// 読み取りが占有中なら画像・ファイルは読みに行かない
    #[test]
    fn guard_busy_reads_become_retry() {
        let out = guarded_clipboard_sync(
            42,
            || 42,
            || false,
            || ClipRead::Busy,
            || panic!("テキストが読めないのに画像を読みに行ってはいけない"),
            || panic!("テキストが読めないのにファイルを読みに行ってはいけない"),
        );
        assert_eq!(out, ClipOutcome::Plan(ClipPlan::Retry));
    }

    /// 回帰: 予約 seq が 0(シーケンス番号の取得失敗)なら観測値に関わらず
    /// 破棄し、秘匿確認も読み取りも行わない。観測 seq が 0 のときも同様
    #[test]
    fn guard_zero_seq_discards_without_reading() {
        let out = guarded_clipboard_sync(
            0,
            || 0,
            || panic!("seq が取得できないのに秘匿確認を行ってはいけない"),
            || panic!("seq が取得できないのに読みに行ってはいけない"),
            || panic!(),
            || panic!(),
        );
        assert_eq!(out, ClipOutcome::DiscardBeforeRead);
        let out = guarded_clipboard_sync(
            42,
            || 0,
            || panic!("観測 seq が 0 なのに秘匿確認を行ってはいけない"),
            || panic!("観測 seq が 0 なのに読みに行ってはいけない"),
            || panic!(),
            || panic!(),
        );
        assert_eq!(out, ClipOutcome::DiscardBeforeRead);
    }

    /// 秘匿指定(KeePass 等の監視除外形式あり)は世代が一致しているときに
    /// 限って判定し、読み取りの前で弾く(既存の clipboard_is_excluded の位置)
    #[test]
    fn guard_excluded_skips_reading() {
        let out = guarded_clipboard_sync(
            42,
            || 42,
            || true,
            || panic!("秘匿指定なのに読みに行ってはいけない"),
            || panic!(),
            || panic!(),
        );
        assert_eq!(out, ClipOutcome::Excluded);
    }

    /// 正系の呼び出し順をモック閉包で記録して検査する: 世代観測(秘匿判定の
    /// 直前) → 秘匿判定 → 読み取り(text → dib → files) → 世代観測(読み取り
    /// 完了の直後)。世代の観測はこの 2 回だけで、Plan は全点一致のときだけ
    #[test]
    fn guard_call_order_is_seq_excluded_reads_seq() {
        let order = std::cell::RefCell::new(Vec::new());
        let out = guarded_clipboard_sync(
            42,
            || {
                order.borrow_mut().push("seq");
                42
            },
            || {
                order.borrow_mut().push("excluded");
                false
            },
            || {
                order.borrow_mut().push("text");
                ClipRead::Missing
            },
            || {
                order.borrow_mut().push("dib");
                ClipRead::Missing
            },
            || {
                order.borrow_mut().push("files");
                ClipRead::Got(vec!["C:\\c.txt".to_string()])
            },
        );
        assert_eq!(
            out,
            ClipOutcome::Plan(ClipPlan::Files(vec!["C:\\c.txt".to_string()]))
        );
        assert_eq!(
            order.into_inner(),
            ["seq", "excluded", "text", "dib", "files", "seq"]
        );
    }

    /// 読み取り完了直後に seq が取得不能(0)になった場合も破棄。
    /// 世代を保証できないため読めた内容を一切使わない
    #[test]
    fn guard_observed_zero_after_read_discards() {
        let mut calls = 0u32;
        let out = guarded_clipboard_sync(
            42,
            || {
                calls += 1;
                if calls == 1 {
                    42
                } else {
                    0
                }
            },
            || false,
            || ClipRead::Got("x".to_string()),
            || panic!("テキストが読めたのに画像を読みに行ってはいけない"),
            || panic!("テキストが読めたのにファイルを読みに行ってはいけない"),
        );
        assert_eq!(out, ClipOutcome::DiscardAfterRead);
    }
}
