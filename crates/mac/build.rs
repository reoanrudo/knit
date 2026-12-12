use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/gui/direct_input.m");
    println!("cargo:rerun-if-changed=src/extend_capture.m");
    println!("cargo:rerun-if-changed=src/gui/webui.m");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        _ => panic!("unsupported macOS architecture"),
    };
    assert!(Command::new("xcrun")
        .args([
            "clang",
            "-arch",
            arch,
            "-mmacosx-version-min=12.0",
            "-fobjc-arc",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-c",
            "src/gui/direct_input.m",
            "-o"
        ])
        .arg(out.join("direct_input.o"))
        .status()
        .unwrap()
        .success());
    assert!(Command::new("xcrun")
        .args([
            "clang",
            "-arch",
            arch,
            "-mmacosx-version-min=12.3",
            "-fobjc-arc",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-c",
            "src/extend_capture.m",
            "-o"
        ])
        .arg(out.join("extend_capture.o"))
        .status()
        .unwrap()
        .success());
    // 設定画面(WKWebView)の窓と合図の受け渡し
    assert!(Command::new("xcrun")
        .args([
            "clang",
            "-arch",
            arch,
            "-mmacosx-version-min=12.0",
            "-fobjc-arc",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-c",
            "src/gui/webui.m",
            "-o"
        ])
        .arg(out.join("webui.o"))
        .status()
        .unwrap()
        .success());
    assert!(Command::new("ar")
        .arg("crs")
        .arg(out.join("libknit_direct_input.a"))
        .arg(out.join("direct_input.o"))
        .arg(out.join("extend_capture.o"))
        .arg(out.join("webui.o"))
        .status()
        .unwrap()
        .success());
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=knit_direct_input");
    println!("cargo:rustc-link-arg=-Wl,-weak_framework,ScreenCaptureKit");
    println!("cargo:rustc-link-lib=framework=WebKit");
    // clang 21 以降は -fobjc-arc で ___isPlatformVersionAtLeast を呼ぶコードを出す。
    // Rust のリンク行は -nodefaultlibs のため、clang ドライバが自動で足す
    // compiler-rt(libclang_rt.osx.a)が入らず未定義シンボルになる。明示的に足す。
    // 場所は上のオブジェクトと同じツールチェーン(xcrun clang)に聞く。
    // PATH 上の clang だと Homebrew LLVM 等が先に来たときに別系統の runtime を
    // リンクする。足せないときは黙って落ちないよう理由を警告へ出す
    //(clang 21 未満では最初から不要なため、ビルドは止めない)
    println!("cargo:rerun-if-env-changed=PATH");
    match find_compiler_rt() {
        Ok(lib) => {
            if let Some(dir) = lib.parent() {
                println!("cargo:rustc-link-search=native={}", dir.display());
                println!("cargo:rustc-link-lib=static=clang_rt.osx");
            }
            // ツールチェーンの差し替え(Command Line Tools の更新)で置き場が
            // 変わったときも build.rs をやり直させる
            println!("cargo:rerun-if-changed={}", lib.display());
        }
        Err(reason) => println!("cargo:warning=compiler-rt をリンクに足せません(clang 21 以降ではリンクが失敗します): {reason}"),
    }
}

/// xcrun clang の compiler-rt(libclang_rt.osx.a)のパス。clang が無い・
/// `-print-runtime-dir` に非対応・ライブラリが無い場合は Err(理由)
fn find_compiler_rt() -> Result<PathBuf, String> {
    let out = Command::new("xcrun")
        .args(["clang", "-print-runtime-dir"])
        .output()
        .map_err(|e| format!("xcrun clang を起動できません: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("clang -print-runtime-dir が失敗しました: {stderr}"));
    }
    let dir = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if dir.as_os_str().is_empty() {
        return Err("clang -print-runtime-dir が空を返しました".into());
    }
    // 置き場は版で違う: runtime の直下、または lib/darwin/
    let lib_darwin = dir.join("lib").join("darwin").join("libclang_rt.osx.a");
    for cand in [dir.join("libclang_rt.osx.a"), lib_darwin] {
        if cand.is_file() {
            return Ok(cand);
        }
    }
    Err(format!(
        "{} に libclang_rt.osx.a がありません",
        dir.display()
    ))
}
