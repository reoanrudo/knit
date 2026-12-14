# 設定画面デザイン(2026-10-19)

生成画像8枚を実装の「正」とする。画像はデザイン確認用で、文言は英語。実装では
`knit-common` の設定仕様(JA/EN)から文言を入れる。

## 画像

| ページ | Mac(macOS 26 Liquid Glass) | Windows(Win11 Fluent) |
|---|---|---|
| 接続 | mac-1-connection.png | win-1-connection.png |
| 画面配置 | mac-2-displays.png | win-2-displays.png |
| 共有 | mac-3-sharing.png | win-3-sharing.png |
| その他 | mac-4-general.png | win-4-general.png |

## 方針

- 内容(ページ構成・順番・文言・既定値・操作)は両OSで同一
- 見た目は各OS標準: Mac = Liquid Glass(NSGlassEffectView/NSVisualEffectView)、
  Windows = Mica + Fluent(DWM の Mica/ダークタイトル + Win32 部品)
- 画像の細部(壁紙・アイコン・スパークライン・画面サムネイル)は実装時に
  実アセット/実データへ置き換える

## 実装状況

- [x] Mac 接続(新規モジュール gui/settings_new.rs、Liquid Glass+カード。スクショ: impl2-mac-1-connection.png)
- [x] Mac 画面配置(同上。impl2-mac-2-displays.png)
- [x] Mac 共有(同上。impl2-mac-3-sharing.png)
- [x] Mac その他(同上。impl2-mac-4-general.png)
- 注: 新UIは `--settings-new` でプレビュー切替
- [x] ナビ切替(ページ内でクリック)・ライト/ダーク・RTTスパークライン(サンプル)
- [ ] 操作の配線(下書き/適用・各トグル・スライダー・接続/診断/再接続・フォルダ・言語)
- [ ] 新旧切替(旧UIを外す)
- [ ] Windows 4ページ(Mica/Fluent)
- [ ] Mac 画面配置
- [ ] Mac 共有
- [ ] Mac その他
- [ ] Windows 接続
- [ ] Windows 画面配置
- [ ] Windows 共有
- [ ] Windows その他
