    //! 受信ファイルの保存(Mac/Windows 共通)。名前の無害化と同名回避を一箇所に置き、
    //! 両側で規則が食い違う(Windows だけ上書きしていた)事故を防ぐ
    use std::path::{Path, PathBuf};

    /// 1 ファイルの受信上限(送信側の合計上限と同じ)
    pub const MAX_FILE: u64 = 10 * 1024 * 1024 * 1024;

    /// 1 コンポーネント(ファイル名)の上限。Windows の実制限と同じ UTF-16 units
    /// で数える(絵文字など BMP 外の文字はサロゲートペアで 2 units。文字数や
    /// バイト数では実制限とずれ、Windows だけ最終リネームに失敗する)
    pub const MAX_NAME_UNITS: usize = 255;

    /// 相対パス(rel)全体の上限(UTF-16 units)。深い日本語フォルダ(1 文字 1 unit)
    /// も現実的な範囲で受け付ける。旧判定(バイト数 480・文字数 200)は日本語
    /// 200 文字=600 バイトが正当なのに弾かれていたため、実制限の単位へ揃えた
    pub const MAX_REL_UNITS: usize = 1000;

    /// 名前の長さを UTF-16 units で数える(Windows のファイル名・パス制限の単位)
    pub fn utf16_len(s: &str) -> usize {
        s.encode_utf16().count()
    }

    /// UTF-16 units 上限内へ切り詰める。char 単位で足すため、サロゲートペアの
    /// 途中(上位サロゲートだけ残る位置)では切らない
    fn truncate_utf16(s: &str, max_units: usize) -> String {
        let mut out = String::new();
        let mut units = 0usize;
        for c in s.chars() {
            let cu = c.len_utf16();
            if units + cu > max_units {
                break;
            }
            out.push(c);
            units += cu;
        }
        out
    }

    /// 受信一時ファイル(.knit-<16進16桁>.part)の形式判定。掃除(sweep_temp_files)
    /// と名前の無害化(sanitize)が同じ規則を共有する: 片方だけ広いと、相手から
    /// 届いたファイルが「残骸」と誤認されて消える隙間が残る。
    /// 桁の部分は create_temp が `{:016x}` で作るのと同じ小文字の 16 進だけを
    /// 認める(大文字・前後の余分は本物の形式ではない)
    fn is_temp_name(name: &str) -> bool {
        let Some(hex) = name.strip_prefix(".knit-") else {
            return false;
        };
        let Some(hex) = hex.strip_suffix(".part") else {
            return false;
        };
        hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_lowercase() && b <= b'f')
    }

    /// 相手から届いたファイル名を、どちらの OS でも安全な単一の名前へ変換する。
    /// パス区切り・予約文字・制御文字は '_'、末尾の '.' と空白は除去(Windows が
    /// 受け付けないため。先頭の '.' は Unix の隠しファイルに意味があるので残す)、
    /// Windows の予約デバイス名(CON/NUL/COM1 等)は先頭に '_' を付ける。
    /// 一時ファイルと同一形式(.knit-<hex16>.part)の名前も先頭に '_' を付ける
    /// (そのままだと起動時の掃除に消されるため)
    pub fn sanitize(name: &str) -> String {
        let mut s: String = name
            .chars()
            .map(|c| match c {
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
                c if c.is_control() => '_',
                c => c,
            })
            .collect();
        s = s
            .trim_start_matches(|c: char| c.is_whitespace())
            .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
            .to_string();
        if utf16_len(&s) > MAX_NAME_UNITS {
            s = truncate_utf16(&s, MAX_NAME_UNITS);
            // 切り詰めで末尾に '.' や空白が露出すると、Windows が保存時に黙って
            // 剥がす/失敗するため、切り詰めた後にもう一度末尾を整える
            s = s
                .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
                .to_string();
        }
        if s.is_empty() {
            return "file".into();
        }
        let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
        let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.len() == 4
                && stem.as_bytes()[3].is_ascii_digit());
        if reserved || is_temp_name(&s) {
            s.insert(0, '_');
        }
        s
    }

    /// ファイル群の指紋(パス+合計サイズ)。同一コピーの再検出・エコーバック判定に
    /// 使う。両 OS で同じ形式にするためここへ置く
    pub fn key(paths: &[String]) -> String {
        let sizes: u64 = paths
            .iter()
            .filter_map(|p| std::fs::metadata(p).ok().map(|m| m.len()))
            .sum();
        format!("{}|{sizes}", paths.join("\u{1}"))
    }

    /// 相手 PC から来たファイルに「外部から入手した」印を付ける。これが無いと、
    /// 受信した実行ファイルや .app が OS の警告(SmartScreen / Gatekeeper)なしで開ける。
    /// 付与できなくても受信自体は続ける(NTFS 以外のドライブ等)
    pub fn mark_untrusted(path: &Path) {
        #[cfg(windows)]
        {
            let mut ads = path.as_os_str().to_owned();
            ads.push(":Zone.Identifier");
            let _ = std::fs::write(ads, "[ZoneTransfer]\r\nZoneId=3\r\n");
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::ffi::OsStrExt;
            unsafe extern "C" {
                fn setxattr(
                    path: *const core::ffi::c_char,
                    name: *const core::ffi::c_char,
                    value: *const core::ffi::c_void,
                    size: usize,
                    position: u32,
                    options: i32,
                ) -> i32;
            }
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            // 形式: フラグ;時刻(16進);取得元アプリ;UUID(省略可)
            let value = format!("0081;{secs:x};Knit;");
            let Ok(p) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
                return;
            };
            unsafe {
                setxattr(
                    p.as_ptr(),
                    c"com.apple.quarantine".as_ptr(),
                    value.as_ptr() as *const core::ffi::c_void,
                    value.len(),
                    0,
                    0,
                );
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = path;
    }

    /// 相対パス付きの受信ファイル名(dir/sub/file.txt。版 14 のフォルダ対応)を
    /// 検証して無害化する。コンポーネント毎に sanitize し、パス遷移(..)・絶対パス・
    /// 空コンポーネント・深すぎるパスは受け付けない(受信側の書き込み先を
    /// 受信フォルダの外へ出させない)。不正な場合は None。
    /// 長さは UTF-16 units で MAX_REL_UNITS まで(深い日本語フォルダも通す)
    pub fn sanitize_rel(name: &str) -> Option<String> {
        if utf16_len(name) > MAX_REL_UNITS {
            return None;
        }
        let mut parts: Vec<String> = Vec::new();
        for comp in name.split('/') {
            if comp.is_empty() {
                return None; // 連続する区切り・先頭末尾の区切りを許さない
            }
            let s = sanitize(comp);
            if s.is_empty() || s == "." || s == ".." {
                return None; // sanitize で「.」「..」に戻る文字列も許さない
            }
            parts.push(s);
        }
        if parts.len() > 16 {
            return None;
        }
        Some(parts.join("/"))
    }

    /// dir のあるドライブの空きバイト数。取得できない環境では None(確認を省略する)
    pub fn available_bytes(dir: &Path) -> Option<u64> {
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::ffi::OsStrExt;
            // statfs64 の先頭レイアウト: [f_bsize u32][f_iosize i32][f_blocks u64]
            // [f_bfree u64][f_bavail u64]。構造体全体は配列を含み数 KB あるため、
            // 十分なバッファへ書かせて先頭フィールドだけ読む
            unsafe extern "C" {
                fn statfs64(path: *const core::ffi::c_char, buf: *mut u8) -> i32;
            }
            let Ok(p) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
                return None;
            };
            let mut buf = vec![0u8; 4096];
            if unsafe { statfs64(p.as_ptr(), buf.as_mut_ptr()) } != 0 {
                return None;
            }
            let field = |off: usize| -> u64 {
                buf[off..off + 8].try_into().map(u64::from_le_bytes).unwrap_or(0)
            };
            let bsize = u32::from_le_bytes(
                buf[0..4].try_into().ok()?,
            ) as u64;
            let bavail = field(24);
            Some(bsize.saturating_mul(bavail))
        }
        #[cfg(windows)]
        {
            unsafe extern "system" {
                fn GetDiskFreeSpaceExW(
                    directory: *const u16,
                    free_bytes_available: *mut u64,
                    total_bytes: *mut u64,
                    total_free_bytes: *mut u64,
                ) -> i32;
            }
            let wide: Vec<u16> = dir
                .as_os_str()
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
            if unsafe {
                GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free)
            } == 0
            {
                return None;
            }
            Some(avail)
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = dir;
            None
        }
    }

    /// 一時ファイル名用の擬似乱数(予測不可能性は不要。衝突回避だけが目的)
    fn temp_salt() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        t ^ (std::process::id() as u64).rotate_left(32)
            ^ COUNTER.fetch_add(0x9E3779B97F4A7C15, Ordering::Relaxed)
    }

    /// parent 内へ一時ファイル(.knit-*.part)を作る。最終名への書き込みを防ぎ、
    ///完了するまで受信フォルダに不完全な実体が見えないようにする
    pub fn create_temp(parent: &Path) -> Option<(std::fs::File, PathBuf)> {
        std::fs::create_dir_all(parent).ok()?;
        for _ in 0..8 {
            let cand = parent.join(format!(".knit-{:016x}.part", temp_salt()));
            if let Ok(f) = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&cand)
            {
                return Some((f, cand));
            }
        }
        None
    }

    /// 受信フォルダに残った一時ファイル(.knit-<16進16桁>.part)を掃除する。
    /// プロセスの異常終了(exit で Drop が走らない経路・クラッシュ・kill)で
    /// 残った残骸を、起動時(まだ受信が始まっていないため安全)に消す保険。
    /// 形式は create_temp が作る名前と厳密に一致する物だけ(相手から届いた
    /// ファイルがたまたま .part で終わる名前でも消さない)。
    /// 戻り値は消した件数(ログ・通知の判断用)
    /// ネストも辿る: 一時ファイルは最終ファイルの親に作られるため、フォルダ受信の
    /// 途中で落ちると `受信先/資料/sub/.knit-*.part` が残る(浅い走査では消せない)。
    /// シンボリックリンクのディレクトリは辿らない(受信先の外へ出ない)
    pub fn sweep_temp_files(dir: &Path) -> usize {
        let mut removed = 0usize;
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.flatten() {
                let Ok(ft) = e.file_type() else {
                    continue;
                };
                if ft.is_dir() {
                    if !ft.is_symlink() {
                        stack.push(e.path());
                    }
                    continue;
                }
                let Some(name) = e.file_name().to_str().map(|n| n.to_string()) else {
                    continue;
                };
                if is_temp_name(&name) && std::fs::remove_file(e.path()).is_ok() {
                    removed += 1;
                }
            }
        }
        removed
    }

    /// ディレクトリのエントリをディスクへ落とす(rename の永続化)。
    /// Windows は std でディレクトリを fsync できないため何もしない
    pub fn sync_dir(dir: &Path) {
        #[cfg(unix)]
        {
            if let Ok(f) = std::fs::File::open(dir) {
                let _ = f.sync_all();
            }
        }
        #[cfg(not(unix))]
        {
            let _ = dir;
        }
    }

    /// rel の親ディレクトリのうち、まだ存在しないものを浅い順に返す。
    /// `unique_final` がディレクトリを作る**前に**呼び、中断時の片付け対象として
    /// 覚えておくために使う(呼び出し後に作成される前提)
    pub fn missing_parent_dirs(base: &Path, rel: &str) -> Vec<PathBuf> {
        let rel_path = Path::new(rel);
        let Some(parent_rel) = rel_path.parent() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut cur = base.to_path_buf();
        for c in parent_rel.components() {
            if let std::path::Component::Normal(name) = c {
                cur.push(name);
                if !cur.exists() {
                    out.push(cur.clone());
                }
            }
        }
        out
    }

    /// 渡されたディレクトリを深い順に削除する。中身が残った(完了ファイル入りの)
    /// ものは削除に失敗するので、リストに残して後で再試行できるようにする
    pub fn remove_empty_dirs(dirs: &mut Vec<PathBuf>) {
        dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        dirs.retain(|p| p.exists() && std::fs::remove_dir(p).is_err());
    }

    /// リネーム先の候補パスを組み立てる("名前 (n).拡張子"。n=0 は素の名前)
    fn candidate(parent: &Path, stem: &str, ext: &str, i: u32) -> PathBuf {
        if i == 0 {
            parent.join(format!("{stem}{ext}"))
        } else {
            parent.join(format!("{stem} ({i}){ext}"))
        }
    }

    /// 同名のファイルがあったときの扱い。既定は安全な Rename(上書きしない)
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum Collision {
        /// 「名前 (n).ext」へ退避する(既定)
        Rename,
        /// 既存を置き換える(利用者が明示したときだけ)
        Overwrite,
        /// 既存があるものは保存せず、データだけ受け取って捨てる
        Skip,
    }

    impl Collision {
        /// 設定文字列から読む(未知の値は安全側の Rename)
        pub fn from_label(value: &str) -> Self {
            match value.trim().to_ascii_lowercase().as_str() {
                "overwrite" | "上書き" => Collision::Overwrite,
                "skip" | "スキップ" => Collision::Skip,
                _ => Collision::Rename,
            }
        }

        pub fn label(self) -> &'static str {
            match self {
                Collision::Rename => "rename",
                Collision::Overwrite => "overwrite",
                Collision::Skip => "skip",
            }
        }

        fn code(self) -> u8 {
            match self {
                Collision::Rename => 0,
                Collision::Overwrite => 1,
                Collision::Skip => 2,
            }
        }

        fn from_code(v: u8) -> Self {
            match v {
                1 => Collision::Overwrite,
                2 => Collision::Skip,
                _ => Collision::Rename,
            }
        }
    }

    static COLLISION: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

    /// 受信側の同名衝突ポリシーを設定する(設定画面と環境変数から。即時反映)
    pub fn set_collision(policy: Collision) {
        COLLISION.store(policy.code(), std::sync::atomic::Ordering::Relaxed);
    }

    pub fn collision() -> Collision {
        Collision::from_code(COLLISION.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// 予約した保存先。Overwrite/Skip では元の名前をそのまま返し、既存の有無を
    /// existed で伝える(Rename は必ず空き名なので false)
    pub struct Reserved {
        pub path: PathBuf,
        pub existed: bool,
    }

    /// 受信ファイルの最終パスを予約する(既定 = Rename)
    pub fn unique_final(base: &Path, rel: &str, taken: &[PathBuf]) -> Option<PathBuf> {
        unique_final_with(base, rel, taken, Collision::Rename).map(|r| r.path)
    }

    /// 衝突ポリシーを指定して最終パスを予約する。実体はまだ作らない。
    /// taken には同じバッチで既に予約済みのパスを渡す(一時ファイルだから
    /// ディスク上の存在確認だけでは重なりを検出できない)
    pub fn unique_final_with(
        base: &Path,
        rel: &str,
        taken: &[PathBuf],
        policy: Collision,
    ) -> Option<Reserved> {
        let rel_path = Path::new(rel);
        let name = rel_path.file_name()?.to_str()?.to_string();
        let parent_rel = rel_path.parent()?;
        let parent = if parent_rel.as_os_str().is_empty() {
            base.to_path_buf()
        } else {
            base.join(parent_rel)
        };
        std::fs::create_dir_all(&parent).ok()?;
        let desired = parent.join(&name);
        if policy != Collision::Rename {
            // 同じバッチ内で同名が来た場合は、転送中のファイル同士を潰さないよう
            // 退避する(ディスク上の既存だけを対象に Overwrite/Skip を効かせる)
            if !taken.contains(&desired) {
                return Some(Reserved {
                    existed: desired.exists(),
                    path: desired,
                });
            }
        }
        let p = Path::new(&name);
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        let ext = p
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        for i in 0..1000u32 {
            let cand = candidate(&parent, &stem, &ext, i);
            if !cand.exists() && !taken.contains(&cand) {
                return Some(Reserved {
                    path: cand,
                    existed: false,
                });
            }
        }
        None
    }

    /// 一時ファイルを最終名へ原子的に公開する(リネーム)。公開先が既に埋まって
    /// いたら "名前 (n).ext" を探す。失敗した場合は呼び出し元が一時ファイルを削除する
    pub fn publish(temp: &Path, desired: &Path) -> std::io::Result<PathBuf> {
        let parent = desired
            .parent()
            .ok_or_else(|| std::io::Error::other("publish: desired has no parent"))?;
        let name = desired
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| std::io::Error::other("publish: desired has no file name"))?;
        let p = Path::new(name);
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        let ext = p
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let mut last_err = None;
        for i in 0..1000u32 {
            let cand = candidate(parent, &stem, &ext, i);
            // Unix の rename は上書きするため、確認してから移す(同一プロセス内の
            // 受信フォルダなので競合の窓は実質的に無い)
            if cand.exists() {
                last_err = Some(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "destination already exists",
                ));
                continue;
            }
            match std::fs::rename(temp, &cand) {
                Ok(()) => return Ok(cand),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last_err = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| std::io::Error::other("publish: no free name")))
    }

    /// 衝突ポリシーを指定して公開する。Overwrite は既存を置き換える
    /// (std の rename は両 OS で置換できる。掴まれている等で失敗したら
    /// 受信フォルダ内に限り、消してからやり直す)
    pub fn publish_with(
        temp: &Path,
        desired: &Path,
        policy: Collision,
    ) -> std::io::Result<PathBuf> {
        match policy {
            Collision::Overwrite => match std::fs::rename(temp, desired) {
                Ok(()) => Ok(desired.to_path_buf()),
                Err(first) => {
                    if desired.exists() && std::fs::remove_file(desired).is_ok() {
                        std::fs::rename(temp, desired)
                            .map(|_| desired.to_path_buf())
                            .map_err(|_| first)
                    } else {
                        Err(first)
                    }
                }
            },
            // Skip は受信側が公開前に捨てるため、ここへは来ない想定。
            // 来たら安全側(退避名)で公開する
            Collision::Skip | Collision::Rename => publish(temp, desired),
        }
    }

    // ---------- 中断した転送の続き(版 18) ----------

    /// 部分ファイルの置き場(受信フォルダ内の隠し)。最終名には見せない
    pub const RESUME_DIR: &str = ".knit-resume";

    /// 部分ファイルの識別子。相対名・宣言サイズ・更新日時が一致するものだけを
    /// 同じ転送の続きとみなす(同名でも別のファイルを混ぜない)
    pub fn resume_key(rel: &str, size: u64, mtime: u64) -> String {
        use blake2::Digest;
        let mut h = blake2::Blake2s256::new();
        h.update(b"knit-resume-v1\0");
        h.update(rel.as_bytes());
        h.update(size.to_le_bytes());
        h.update(mtime.to_le_bytes());
        crate::update::to_hex(&h.finalize())
    }

    fn resume_path(base: &Path, rel: &str, size: u64, mtime: u64) -> PathBuf {
        base.join(RESUME_DIR)
            .join(format!("{}.part", resume_key(rel, size, mtime)))
    }

    /// 受信途中の実体を部分ファイルとして退避する(最終名には見せない)。
    /// 既に置き場にある実体はそのまま残す
    pub fn retain_partial(
        base: &Path,
        rel: &str,
        size: u64,
        mtime: u64,
        tmp: &Path,
    ) -> Option<PathBuf> {
        let dest = resume_path(base, rel, size, mtime);
        if tmp == dest {
            return Some(dest);
        }
        std::fs::create_dir_all(dest.parent()?).ok()?;
        if std::fs::rename(tmp, &dest).is_err() {
            std::fs::copy(tmp, &dest).ok()?;
            let _ = std::fs::remove_file(tmp);
        }
        Some(dest)
    }

    /// 続きから受けられる部分を探す。戻り値は (部分のパス, 受信済みバイト数)。
    /// 宣言サイズ以上の実体は「完了直前で止まった残骸」なので続きに使わない
    pub fn find_partial(base: &Path, rel: &str, size: u64, mtime: u64) -> Option<(PathBuf, u64)> {
        let path = resume_path(base, rel, size, mtime);
        let len = std::fs::metadata(&path).ok()?.len();
        if len == 0 {
            return None;
        }
        if len >= size {
            let _ = std::fs::remove_file(&path);
            return None;
        }
        Some((path, len))
    }

    /// 先頭 offset バイトのハッシュ(送信側と受信側の照合用)。
    /// 実体が offset より短い・読めない場合は None(続きとして使わない)
    pub fn prefix_hash(path: &Path, offset: u64) -> Option<[u8; 32]> {
        use blake2::Digest;
        use std::io::Read;
        let mut f = std::fs::File::open(path).ok()?;
        let mut h = blake2::Blake2s256::new();
        let mut left = offset;
        let mut buf = [0u8; 64 * 1024];
        while left > 0 {
            let want = left.min(buf.len() as u64) as usize;
            let n = f.read(&mut buf[..want]).ok()?;
            if n == 0 {
                return None;
            }
            h.update(&buf[..n]);
            left -= n as u64;
        }
        Some(h.finalize().into())
    }

    /// 部分を捨てる(明示中止・最初からのやり直しのとき)
    pub fn discard_partial(base: &Path, rel: &str, size: u64, mtime: u64) {
        let _ = std::fs::remove_file(resume_path(base, rel, size, mtime));
    }

    /// 常駐中に掃除を空ける最短間隔。起動時の 1 回では、24 時間動き続ける
    /// 運用で部分ファイルが溜まり続けるため、受信経路が張られるたびに呼び、
    /// この間隔だけ空けて実行する
    pub const PURGE_INTERVAL_SECS: u64 = 3600;

    /// 掃除を実行する時期か(純関数)。last=0 は未実行=初回なので必ず実行する
    fn purge_due(now_ms: u64, last_ms: u64) -> bool {
        last_ms == 0 || now_ms.saturating_sub(last_ms) >= PURGE_INTERVAL_SECS * 1000
    }

    /// 前回の掃除から PURGE_INTERVAL_SECS 以上経ったときだけ期限切れの部分を
    /// 掃除する(プロセス全体で 1 つの間隔。受信リンクが張られた時に呼ぶ)。
    /// 戻り値は消した件数(間隔内は 0)
    pub fn purge_expired_partials_periodically(base: &Path, ttl_secs: u64) -> usize {
        use std::sync::atomic::{AtomicU64, Ordering};
        static LAST_PURGE_MS: AtomicU64 = AtomicU64::new(0);
        let now = crate::clipclock::wall_ms();
        let last = LAST_PURGE_MS.load(Ordering::Relaxed);
        if !purge_due(now, last) {
            return 0;
        }
        LAST_PURGE_MS.store(now, Ordering::Relaxed);
        purge_expired_partials(base, ttl_secs)
    }

    /// 期限切れ(更新から ttl 秒以上)の部分を掃除する。起動時と常駐中
    /// (purge_expired_partials_periodically)に呼ぶ。戻り値は消した件数
    pub fn purge_expired_partials(base: &Path, ttl_secs: u64) -> usize {
        let dir = base.join(RESUME_DIR);
        let Ok(rd) = std::fs::read_dir(&dir) else {
            return 0;
        };
        let now = std::time::SystemTime::now();
        let mut removed = 0;
        for e in rd.flatten() {
            let Ok(md) = e.metadata() else {
                continue;
            };
            let age = md
                .modified()
                .ok()
                .and_then(|t| now.duration_since(t).ok())
                .map(|d| d.as_secs())
                .unwrap_or(u64::MAX);
            if age >= ttl_secs && std::fs::remove_file(e.path()).is_ok() {
                removed += 1;
            }
        }
        removed
    }

    /// 相手のファイルの更新日時を復元する(秒精度。失敗しても転送成否には影響しない)。
    /// 相手が指定した異常に大きな値では加算がオーバーフローして panic するため、
    /// 範囲外の値は無視する
    pub fn set_mtime(path: &Path, unix_secs: u64) {
        let Some(t) = mtime_from_unix(unix_secs) else {
            return;
        };
        if let Ok(f) = std::fs::File::options().write(true).open(path) {
            let _ = f.set_modified(t);
        }
    }

    /// 既に開いているハンドルへ更新日時を設定する。受信側は一時ファイルを閉じる
    /// 直前にこれを呼ぶので、`set_mtime` の「open + futimens + close」の往復
    /// (パスを渡すための開き直し)が 1 ファイルにつき 1 回減る。
    /// 書き込みが終わった fd に対して呼ぶこと(以後に書き込むと OS が更新日時を
    /// 上書きするため、受信側は最後の DATA の後に呼んでいる)
    pub fn set_mtime_file(f: &std::fs::File, unix_secs: u64) {
        let Some(t) = mtime_from_unix(unix_secs) else {
            return;
        };
        let _ = f.set_modified(t);
    }

    /// unix 秒 → SystemTime。0(未指定)と加算がオーバーフローする異常値は None
    fn mtime_from_unix(unix_secs: u64) -> Option<std::time::SystemTime> {
        if unix_secs == 0 {
            return None;
        }
        std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(unix_secs))
    }

#[cfg(test)]
mod tests {
    use super::*;

    /// 切り詰めの上限は Windows の実制限と同じ UTF-16 units(255)。日本語(BMP 内)
    /// は 1 文字 1 unit のため 255 文字まで、絵文字は 1 文字 2 units のため
    /// 127 文字まで入る
    #[test]
    fn sanitize_truncates_to_255_utf16_units() {
        let jp = "あ".repeat(MAX_NAME_UNITS);
        assert_eq!(sanitize(&jp).chars().count(), MAX_NAME_UNITS);
        let jp_over = "あ".repeat(MAX_NAME_UNITS + 10);
        assert_eq!(utf16_len(&sanitize(&jp_over)), MAX_NAME_UNITS);

        // 絵文字 128 個 = 256 units > 255。旧判定(文字数 200)では 128 文字が
        // そのまま通り、Windows の 255 units 制限に引っかかっていた
        let emoji = "😀".repeat(128);
        let cut = sanitize(&emoji);
        assert_eq!(utf16_len(&cut), MAX_NAME_UNITS - 1, "最後の絵文字(2 units)を入れると超えるため 254 units で止まる");
        assert_eq!(cut.chars().count(), 127, "サロゲートペアの途中で切らない");
    }

    /// 切り詰めた位置の末尾に '.' や空白が露出したら、切り詰め後にもう一度
    /// 末尾を整える(Windows は末尾の '.'・空白を受け付けず、保存時に黙って
    /// 剥がされたり失敗したりする)
    #[test]
    fn sanitize_retrims_dots_exposed_by_truncation() {
        // 254 文字 + ".bb" = 258 units → 255 units で切ると末尾が '.' になる
        let name = format!("{}..bb", "a".repeat(254));
        let cut = sanitize(&name);
        assert!(!cut.ends_with('.'), "切り詰め後の末尾に '.' を残さない: {cut:?}");
        assert!(!cut.ends_with(' '), "切り詰め後の末尾に空白を残さない");
        // 切り詰めで全て剥がれた(空白・ドットだけの長い名前)場合は既定名へ落ちる
        assert_eq!(sanitize(&"  ".repeat(300)), "file");
    }

    /// rel の上限は UTF-16 units で 1000。深い日本語フォルダ(旧判定の
    /// バイト数 480 では 160 文字で弾かれていた)も通る
    #[test]
    fn sanitize_rel_accepts_deep_japanese_paths_up_to_1000_units() {
        // 日本語 200 文字 = 200 units(旧: 600 バイト > 480 で拒否されていた)
        assert_eq!(sanitize_rel(&"あ".repeat(200)).as_deref(), Some("あ".repeat(200).as_str()));
        // 深い階層の合計で判定する(コンポーネント毎ではない)
        let deep = vec!["あ".repeat(60); 3].join("/");
        assert_eq!(utf16_len(&deep), 182);
        assert!(sanitize_rel(&deep).is_some());
        // 境界: ちょうど 1000 units は通る
        let just = vec!["あ".repeat(997), "aa".to_string()].join("/");
        assert_eq!(utf16_len(&just), MAX_REL_UNITS);
        assert!(sanitize_rel(&just).is_some());
        // 1001 units は拒否
        let over = "あ".repeat(MAX_REL_UNITS + 1);
        assert!(sanitize_rel(&over).is_none());
    }

    /// rel 内の各コンポーネントは sanitize(255 units 切り詰め)を通る
    #[test]
    fn sanitize_rel_truncates_each_component() {
        let rel = format!("{}/{}", "あ".repeat(300), "b.txt");
        let got = sanitize_rel(&rel).unwrap();
        let parts: Vec<&str> = got.split('/').collect();
        assert_eq!(parts.len(), 2);
        assert_eq!(utf16_len(parts[0]), MAX_NAME_UNITS);
        assert_eq!(parts[1], "b.txt");
    }

    /// 受信名が一時ファイルと同一形式(.knit-<hex16>.part)なら先頭へ '_' を付け、
    /// 起動時の掃除に消されない名前へ変える。先頭の '.' 自体は Unix の隠しファイル
    /// として意味があるので、形式が違うドットファイルには触れない
    #[test]
    fn sanitize_renames_files_sharing_the_temp_name_shape() {
        assert_eq!(
            sanitize(".knit-0123456789abcdef.part"),
            "_.knit-0123456789abcdef.part"
        );
        assert_eq!(
            sanitize(".knit-ffffffffffffffff.part"),
            "_.knit-ffffffffffffffff.part"
        );
        // 16 桁でなければ一時ファイルの形式ではない: そのまま(隠しファイル扱い)
        assert_eq!(sanitize(".knit-0123456789abcde.part"), ".knit-0123456789abcde.part");
        assert_eq!(sanitize(".knit-0123456789abcdef.par"), ".knit-0123456789abcdef.par");
        assert_eq!(sanitize(".knit-notes.md"), ".knit-notes.md");
        assert_eq!(sanitize(".part"), ".part");
    }
}

/// 中断した転送の続き(部分ファイル置き場)の単体テスト
#[cfg(test)]
mod resume_store_tests {
    use super::{find_partial, prefix_hash, purge_expired_partials, retain_partial, resume_key};

    fn scratch() -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "knit-resume-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 同じ相対名でもサイズ・更新日時が違えば別の部分として扱う
    #[test]
    fn key_separates_name_size_and_mtime() {
        let a = resume_key("資料/a.bin", 100, 1);
        assert_eq!(a, resume_key("資料/a.bin", 100, 1), "決定的");
        assert_ne!(a, resume_key("資料/a.bin", 101, 1));
        assert_ne!(a, resume_key("資料/a.bin", 100, 2));
        assert_ne!(a, resume_key("資料/b.bin", 100, 1));
    }

    /// 退避した部分の受信済みバイト数と前置ハッシュが一致し、期限つきで消える
    #[test]
    fn retain_find_prefix_and_purge_round_trip() {
        let dir = scratch();
        let tmp = dir.join(".knit-0000000000000001.part");
        std::fs::write(&tmp, b"0123456789").unwrap();
        let kept = retain_partial(&dir, "a.bin", 100, 5, &tmp).unwrap();
        assert!(kept.exists() && !tmp.exists());
        let (path, have) = find_partial(&dir, "a.bin", 100, 5).unwrap();
        assert_eq!(have, 10);
        assert_eq!(std::fs::read(&path).unwrap(), b"0123456789");
        // 前置ハッシュは先頭 4 バイトの BLAKE2s と一致し、同じ入力で決定的
        let h = prefix_hash(&path, 4).unwrap();
        assert_eq!(Some(h), prefix_hash(&path, 4));
        assert!(prefix_hash(&path, 999).is_none(), "実体より長い前置は不可");
        // サイズ以上になった部分は完了直前の残骸として捨てる
        std::fs::write(&path, vec![0u8; 100]).unwrap();
        assert!(find_partial(&dir, "a.bin", 100, 5).is_none());
        // ttl 0 は全部掃除(期限切れの検証)
        std::fs::write(dir.join(super::RESUME_DIR).join("x.part"), b"x").unwrap();
        assert_eq!(purge_expired_partials(&dir, 0), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 常駐中の掃除の間隔判定: 初回は実行・1 時間以内はしない・過ぎたら実行。
    /// 判定を純関数にしているのは、プロセス共通の static を触らずに試験するため
    #[test]
    fn periodic_purge_runs_first_then_waits_for_the_interval() {
        use super::{purge_due, PURGE_INTERVAL_SECS};
        let hour_ms = PURGE_INTERVAL_SECS * 1000;
        assert!(purge_due(1_000, 0), "初回(last=0)は必ず実行する");
        assert!(purge_due(hour_ms, 0));
        assert!(!purge_due(hour_ms - 1, 1), "間隔内は実行しない");
        assert!(purge_due(1 + hour_ms, 1), "ちょうど間隔で実行する");
        assert!(purge_due(10 * hour_ms, 1));
        // 時計が巻き戻った(now < last)ときも、掃除だらけにしない
        assert!(!purge_due(500, 100_000), "巻き戻りでは実行しない");
    }
}

/// 起動時の一時ファイル掃除(sweep_temp_files)の単体テスト
#[cfg(test)]
mod sweep_temp_tests {
    use super::sweep_temp_files;

    /// 一時掃除用の孤立ディレクトリを作る(並列テスト・連続実行での衝突を避ける)。
    /// 時刻の解像度は OS によって粗いため、連番も併せて一意性を担保する
    fn scratch() -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "knit-sweep-{}-{}-{seq}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 残骸(.knit-*.part)だけが消え、受信済みファイルと .part 以外のドット
    /// ファイルは残る(受信フォルダの他の内容を誤って消さないこと)
    #[test]
    fn sweeps_only_leftover_part_files() {
        let dir = scratch();
        let part1 = dir.join(".knit-0000000000000001.part");
        let part2 = dir.join(".knit-ffffffffffffffff.part");
        std::fs::write(&part1, b"leftover").unwrap();
        std::fs::write(&part2, b"leftover2").unwrap();
        let keep = dir.join("受信済み.txt");
        std::fs::write(&keep, b"ok").unwrap();
        let dotfile = dir.join(".knit-notes.md");
        std::fs::write(&dotfile, b"ok").unwrap();
        let subdir = dir.join("資料");
        std::fs::create_dir_all(&subdir).unwrap();
        assert_eq!(sweep_temp_files(&dir), 2, ".part の残骸だけを数える");
        assert!(!part1.exists(), "残骸の一時ファイルは消える");
        assert!(!part2.exists(), "残骸の一時ファイルは消える");
        assert!(keep.exists(), "受信済みファイルは残る");
        assert!(dotfile.exists(), ".part 以外のドットファイルは残る");
        assert!(subdir.exists(), "フォルダは残る");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 存在しないディレクトリでは何も起きない(起動時の初回呼び出しでも安全)
    #[test]
    fn missing_directory_is_silent_noop() {
        let missing = std::env::temp_dir().join(format!(
            "knit-sweep-missing-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        assert_eq!(sweep_temp_files(&missing), 0);
    }

    /// 掃除は create_temp が作る名前(.knit- + 16進16桁 + .part)と厳密一致する
    /// 物だけを消す。相手から届いたファイルがたまたま .knit-* や .part を
    /// 含む名前でも、形式が違えば残る(誤削除の回帰防止)
    #[test]
    fn sweep_spares_names_that_do_not_match_the_temp_shape_exactly() {
        let dir = scratch();
        let keep_hex15 = dir.join(".knit-0123456789abcde.part"); // 15桁
        let keep_hex17 = dir.join(".knit-0123456789abcdef0.part"); // 17桁
        let keep_upper = dir.join(".knit-0123456789ABCDEF.part"); // 大文字
        let keep_nonhex = dir.join(".knit-zzzzzzzzzzzzzzzz.part"); // 16桁だが hex でない
        let keep_partial = dir.join(".part");
        let keep_plain = dir.join(".knit-part");
        for f in [&keep_hex15, &keep_hex17, &keep_upper, &keep_nonhex, &keep_partial, &keep_plain] {
            std::fs::write(f, b"received").unwrap();
        }
        assert_eq!(sweep_temp_files(&dir), 0, "形式が違う物は 1 つも消さない");
        for f in [&keep_hex15, &keep_hex17, &keep_upper, &keep_nonhex, &keep_partial, &keep_plain] {
            assert!(f.exists(), "形式が違う名前は残る: {}", f.display());
        }
        // 対照: 厳密に一致する物だけは消える
        let real = dir.join(".knit-0000000000000000.part");
        std::fs::write(&real, b"leftover").unwrap();
        assert_eq!(sweep_temp_files(&dir), 1);
        assert!(!real.exists(), "本物の一時ファイルは消える");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// ネストした一時ファイルも消える(フォルダ受信の途中で落ちた場合)
    #[test]
    fn sweeps_temp_files_inside_nested_folders() {
        let dir = scratch();
        std::fs::create_dir_all(dir.join("資料/sub")).unwrap();
        let part = dir.join("資料/sub/.knit-0123456789abcdef.part");
        std::fs::write(&part, b"x").unwrap();
        let keep = dir.join("資料/sub/keep.bin");
        std::fs::write(&keep, b"k").unwrap();
        assert_eq!(sweep_temp_files(&dir), 1, "ネストも数える");
        assert!(!part.exists(), "ネストした残骸は消える");
        assert!(keep.exists(), "受信済みは残る");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 中断時に作ったディレクトリを深い順に片付ける(中身があるものは残す)
    #[test]
    fn empty_dirs_are_removed_from_the_deepest_and_kept_when_filled() {
        let dir = scratch();
        std::fs::create_dir_all(dir.join("a/b/c")).unwrap();
        std::fs::create_dir_all(dir.join("d")).unwrap();
        std::fs::write(dir.join("d/keep.bin"), b"k").unwrap();
        // 実際の記録は浅い順に全階層を含む(a と a/b と a/b/c)
        let mut dirs = vec![dir.join("a"), dir.join("a/b"), dir.join("a/b/c"), dir.join("d")];
        super::remove_empty_dirs(&mut dirs);
        assert!(!dir.join("a").exists(), "空の連鎖は根元まで消える");
        assert!(dir.join("d").exists(), "中身のあるディレクトリは残る");
        assert_eq!(dirs.len(), 1, "残ったものだけを保持する");
        std::fs::remove_dir_all(&dir).ok();
    }
}
