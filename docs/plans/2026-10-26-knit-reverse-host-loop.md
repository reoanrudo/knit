# 逆方向(Win=サーバ)ホスト強化ループ(9周) — 設計

- 設計日: 2026-10-26 / 状態: **未実行**(実行時に冒頭へ実施日・基準コミット・基準テスト数を記入)
- 対象: 逆方向構成 = **Windows=サーバ(ホスト役) / Mac=クライアント**(docs/distribution.md §6)
- 対象外: 既定(Mac=サーバ)経路の仕様変更 / Win→Mac 方向の未実装機能(IME 引継ぎ・Continue Here 逆方向)。
  両方向に安全な共通部(crates/common)の改善は含む

## 目的

逆方向は実機では動作検証済み(distribution.md「どちらの方向も実機で動作検証済み」)だが、

- 切替が両側 .env の手動編集+両側再起動
- Windows 側ファイアウォール許可が手動 netsh(管理者1回)
- 音声に KNIT_AUDIO_HOST=<Mac側IP> の手動指定が必須
- 壊れたときの自己診断・文書が既定方向に比べて薄い

という「立てる・直す」局面の投資が薄い。観点別周回で潰し、**受け入れ側が案内1枚で
逆方向を立てられ、壊れたら診断で原因が分かる**状態にする。
基準:「ネットワーク制約で逆方向を選ぶ人が、案内1枚で30分以内に安定稼働に届くか」。

## 現状のギャップ(設計時点。reviewer は各周で最新を引き直すこと)

| # | ギャップ | 証拠(2026-10-26 時点) |
|---|---|---|
| G1 | 逆方向への切替が両側 .env 手動編集+両側再起動。GUI 導線なし | docs/distribution.md:115-126 |
| G2 | Windows 側 FW 受信許可が手動 netsh(管理者1回)。許可漏れの検出・案内なし | docs/distribution.md:123,216 |
| G3 | 逆方向で KNIT_AUDIO_HOST=<Mac側IP>(手動IP指定)が必須 | docs/distribution.md:147 |
| G4 | 自動発見(UDP 24903)の応答待受はホスト役のみ。逆方向での発見の挙動が文書化されていない(要確認) | crates/win/src/diag.rs:32-34 |
| G5 | 診断の待受要件はホスト役前提。Mac=クライアント役時の診断の過不足は未整備(要確認) | crates/win/src/diag.rs:26-34 |
| G6 | AP 隔離環境で待受を Tailscale IP に限定すると再接続ループになる実績(経路昇格との相互作用) | docs/distribution.md:123 |
| G7 | 双方向同時転送で逆方向が止まる回帰の既知対策があり、回帰試験で守る必要 | crates/common/src/bulk.rs:1636,2172 |
| G8 | 役割の指示経路が .env と GUI トグル(tray host_mode_pref)に分かれ、表記ゆれの実績 | crates/win/src/diag.rs:67-69, CHANGELOG.md:160 |
| G9 | 「逆方向」が2義(構成の逆 / Win→Mac のデータ方向)に使われており文書が混同気味 | README.md:74, docs/usage.md:287-291 |

## 実行方法

各周を直列に回す(先例 prefs-simplify-loop・role-loop の型を継承):

1. **read-only reviewer** — その周の観点1つで指摘最大5件。すべて file:line(または文書の行)の証拠付き。
   台帳に載った処理済み指摘の再提案は禁止
2. **builder** — 全件対処、または見送り理由を付ける。**1周1コミット・差分150行以内**。
   3回直して検証が通らなければ全破棄して no_change を正直に報告
3. **検証 → コミット** — 検証レール表に従う。crates/win を触った周はその場でブランチ push し
   CI(windows-latest) を待ってから次の周へ
4. **9周を前半4周+後半5周に分割**して実行(長時間実行の全損防止)
5. 実行 harness は不問(DSH subagent / teammate / ZCode)。役割と手順だけが仕様

### 検証レール(macOS リード環境の制約に合わせる)

| 変更対象 | 検証 |
|---|---|
| crates/common | cargo test -p knit-common + cargo test --workspace --exclude knit-win |
| crates/mac | cargo build -p knit-mac + cargo test --workspace --exclude knit-win |
| crates/win | ローカル不可(rustup 不在・2026-10-26 時点)。**push → ci.yml windows job を必須ゲートにする** |
| docs | 記述が実装と対応するかを reviewer が行番号で確認 |

- ブランチ: `loop/reverse-host`。**main への merge は最終検収後のみ**
- 禁止(安全柵): main 直接 push / rebase / reset --hard / commit --amend / 依存追加 /
  `.github/**` のループ中編集 / 既存テストの削除・骨抜き・条件緩和

### 保護リスト(検収で全項目照合。先例の学習: 変更の圧力は前ループの改善を壊す)

1. 既定(Mac=サーバ)経路の全機能(境界切替・クリップボード・ファイル・音声・IME・Continue Here)の挙動
2. Tailscale CGNAT(100.64.0.0/10)外の接続元即拒否(distribution.md:127)
3. 連続認証失敗による受付鈍化(最大5秒)の強度(distribution.md:217)
4. ポート 24900-24903 とプロトコル後方互換(旧版の未知行無視)
5. .env 優先順(環境変数 > exe 同階層 .env > ~/.config/knit/env)と既存 .env の読み込み互換
6. Windows トレイの「ホストとして待ち受ける」既存トグルの挙動(diag.rs:69)
7. role-loop の11コミット(接続並行ダイヤル・終了確認・診断語彙拡大ほか)と prefs 系2ループの成果

## 周の観点(ローテーション)

| 周 | 観点 | 対処候補(例。reviewer の指摘が本体) |
|---|---|---|
| 1 | 用語・文書の整合(G9,G8) | 「逆方向」「ホスト」の定義統一、distribution/usage/README の逆方向節の整合点検 |
| 2 | 設定導線(G1) | 切替手順の案内(コマンド/手順の自動表示)、役割不整合の早期検出と文言 |
| 3 | ファイアウォール(G2) | 許可状態の診断検出、netsh コマンドの提示導線(昇格の実行は人間確認) |
| 4 | 音声経路(G3) | KNIT_AUDIO_HOST 必須の解消案(hello でのアドレス交換等)か、必須理由の明示と案内 |
| 5 | 発見と診断(G4,G5) | 逆方向時の discover の挙動整備・文書化、Mac=クライアント時の診断行の過不足 |
| 6 | 再接続・堅牢性(G6) | 経路昇格失敗時の挙動と切断理由の表示、common 側の再現テスト追加 |
| 7 | 双方向同時転送の回帰防壁(G7) | bulk の双方向同時テスト拡充、keepalive try_lock 回帰の固定テスト |
| 8 | UI・状態表示 | Win ステータス窓・トレイのホスト役表示と Mac メニューのクライアント役表示の整合、方向の表示 |
| 9 | 総仕上げ・検収 | 下記の検収手順 |

## 最終検収(周9。lead が独立に実施。自己申告は採らない)

1. cargo test --workspace --exclude knit-win が基準比で減っていない(追加は可)
2. cargo build -p knit-mac の警告数が基準比で増えていない
3. ブランチ CI の windows job が全緑
4. 保護リスト全項目をコードで照合
5. **実機確認リストを別紙化して人間へ引継ぎ**(Mac/Win を逆役割で起動し: 接続・境界切替・
   クリップボード双方向・ファイル双方向・音声・RTT 表示・診断表示・FW 案内)。
   先例の「実機確認が残る」申し送りを、名前のある引継ぎ物にする
6. CHANGELOG.md と usage.md へ反映

## 事前条件(実行開始前に整える)

- 作業ツリーの WIP(crates/mac/src/gui*・spike/・docs/design/ 等 2026-10-26 時点)をコミットまたは退避し、
  基準コミットを記録
- origin(github.com:reoanrudo/knit.git)へ push でき、ci.yml の windows job が走ることを確認
- 基準値の記録: cargo test --workspace --exclude knit-win の総数 / cargo build -p knit-mac の警告数
- 台帳 docs/plans/2026-10-26-knit-reverse-host-loop-ledger.md を空で作成

## 記録様式(各周・台帳へ)

周 / 観点 / 指摘(証拠 file:line) / 対処 or 見送り理由 / 検証結果(test 総数・CI 成否) / コミット。
最後に「実機確認が残る項目」を必ず集計する。
