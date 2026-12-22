# Hash Tools

Hash Tools 是 Windows x64 的離線雜湊計算與驗證工具。v0.4.0 支援台灣繁體中文、英文及日文，以 Windows 11 x64 為驗收平台。

## 下載

v0.4.0 提供 Windows x64 Portable ZIP 與 MSI。兩種封裝使用相同的 Hash Tools 執行檔。

- [Portable ZIP](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.4.0/Hash-Tools-0.4.0-x64-Portable.zip)
- [MSI 安裝程式](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.4.0/Hash-Tools-0.4.0-x64.msi)
- [SHA256SUMS.txt](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.4.0/SHA256SUMS.txt)
- [v0.4.0 發布說明](https://github.com/Kaido-MSVC/Hash-Tools/releases/tag/v0.4.0)

### v0.3.0 歷史版本

- [Portable ZIP](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.3.0/Hash-Tools-0.3.0-x64-Portable.zip)
- [MSI 安裝程式](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.3.0/Hash-Tools-0.3.0-x64.msi)
- [SHA256SUMS.txt](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.3.0/SHA256SUMS.txt)
- [發布說明](https://github.com/Kaido-MSVC/Hash-Tools/releases/tag/v0.3.0)

### v0.2.0 歷史版本

- [Portable ZIP](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.2.0/Hash-Tools-0.2.0-x64-Portable.zip)
- [MSI 安裝程式](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.2.0/Hash-Tools-0.2.0-x64.msi)
- [SHA256SUMS.txt](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.2.0/SHA256SUMS.txt)
- [發布說明](https://github.com/Kaido-MSVC/Hash-Tools/releases/tag/v0.2.0)

### v0.1.0 歷史版本

- [Portable ZIP](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.1.0/Hash-Tools-0.1.0-x64-Portable.zip)
- [MSI 安裝程式](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.1.0/Hash-Tools-0.1.0-x64.msi)
- [SHA256SUMS.txt](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.1.0/SHA256SUMS.txt)
- [發布說明](https://github.com/Kaido-MSVC/Hash-Tools/releases/tag/v0.1.0)

## 使用方式

| 工作 | 操作 |
| --- | --- |
| **雜湊計算** | 新增或拖入檔案、資料夾，選擇演算法，再開始計算。勾選「包含子資料夾」可遞迴掃描。選擇結果列即可查看完整雜湊值或複製。 |
| **雜湊比對** | 選擇來源檔案並貼上預期雜湊值。程式依長度與十六進位字元辨識演算法，忽略前後空白與英文字母大小寫。可加 0x 開頭。SHA-256、SHA3-256、Keccak-256 與 BLAKE3 長度相同，貼上 64 個字元時會同時檢查四種，並顯示相符的演算法。也可從選單指定一種演算法。 |
| **檔案比對** | 選擇檔案 A、B 及演算法。結果會列出兩檔的大小與雜湊值。 |
| **匯出校驗清單** | 清單上的檔案全數計算完成後，選擇來源檔案的共同上層資料夾。每種演算法各輸出一份 UTF-8 清單，檔名依序為 MD5SUMS.txt、SHA1SUMS.txt、SHA256SUMS.txt、SHA512SUMS.txt、SHA3-256SUMS.txt、KECCAK256SUMS.txt、BLAKE3SUMS.txt。覆寫既有清單時需確認。 |
| **驗證與報告** | 選擇校驗清單及其相對路徑所對應的本機資料夾。選擇結果列可查看詳細資訊，完成後可匯出 UTF-8 文字報告。 |
| **設定與關於** | 設定語言、外觀、預設演算法、雜湊值大小寫、資料夾遞迴及記住上次使用的資料夾。可查看版本與授權。 |

預設使用 SHA-256。MD5 與 SHA-1 適合舊格式相容。安全性驗證請使用由可信管道取得的 SHA-256、SHA-512 或 SHA3-256 預期值。檔案大小與雜湊值一致，代表這些比對項目一致。判定兩檔逐位元組相同須另作內容比對。

## 介面語言

在「設定與關於」的「語言」下拉選單可選擇跟隨系統、繁體中文、English 或日本語。首次啟動會跟隨目前 Windows 使用者的顯示語言。繁體中文系統使用繁體中文，日文系統使用日文，其餘以英文顯示。手動偏好會保存，選回跟隨系統時會重新判斷 Windows 顯示語言。

切換立即生效，並保留已選取的檔案、雜湊結果及背景作業。校驗報告使用開始匯出時的介面語言，GNU 校驗清單格式維持相容。Windows 原生對話方塊的系統控制項使用 Windows 的顯示語言。

三種介面語言透過 Slint 內嵌到執行檔。

## 開始使用

解壓縮整個 Portable ZIP，再執行 `Hash-Tools/HashTools.exe`。設定保存在 `%LOCALAPPDATA%\Hash Tools\settings-v1.txt`。

### 從舊版 MSI 改用 Portable

**MSI** 請在檔案總管雙擊安裝檔，由 Windows Installer 在需要時顯示 UAC 同意畫面。安裝範圍為目前使用者。可在安裝位置頁按「變更」選擇資料夾，在「安裝選項」頁選擇是否建立桌面捷徑，完成頁可勾選啟動 Hash Tools。安裝精靈使用英文，應用程式語言可獨立設定。

**升級與移除** 請使用安裝舊版 MSI 的同一個 Windows 帳戶執行 v0.4.0 MSI，安裝精靈預設沿用舊版位置。可在 Windows「已安裝的應用程式」解除安裝。使用者偏好存於 `%LOCALAPPDATA%\Hash Tools`，Portable 與 MSI 共用這個位置。

`SHA256SUMS.txt` 列出 MSI 與 Portable ZIP 的 SHA-256。下載與升級方式以本頁和 v0.4.0 發布說明為準。

## 安全性及相容性

- 雜湊從唯讀控制代碼串流計算。作業以 1 MiB 緩衝區分批讀取。取消會在目前的同步讀取返回後生效。
- 清單驗證支援 GNU untagged 的空格與星號標記，兩者均以檔案原始位元組計算。支援 UTF-8 BOM、LF 與 CRLF 清單，以及空行和以 # 開頭的註解。
- 清單的副檔名或檔名標明演算法時（例如 檔名.sha256、SHA3-256SUMS.txt、檔名.keccak256、檔名.b3），64 字元的雜湊值只以該演算法驗證，副檔名優先。其他檔名先以 SHA-256 驗證，不一致時再重讀一次，同時嘗試 SHA3-256、Keccak-256 與 BLAKE3。若符合，結果列為通過，並在詳細資訊註明清單檔名未標明演算法。
- SHA3-256 採 FIPS 202 標準。Keccak-256 是以太坊使用的版本，兩者填充方式不同，結果也不同。
- 驗證資料夾限本機磁碟。清單項目禁止絕對與 UNC 路徑、上層穿越、替代資料流、裝置保留名稱、符號連結、重新解析點與多硬連結檔案。
- 單份校驗清單上限為 16 MiB、20,000 行、每行 16 KiB。每個相對路徑最多 128 層。批次最多列入 20,000 個檔案，資料夾掃描會略過重新解析點。
- 匯出清單時請選擇所有來源都位於其下的本機資料夾。若來源跨磁碟，請分批產生相對路徑清單。匯出的雜湊值代表計算當下所讀取的內容。
- 請在自己控制的目錄匯出報告與清單。覆寫前會複查目標，替換時透過 Windows 建立原檔備份。具目錄修改權的其他程序仍可能在最後一次複查後換入同名檔案。若備份與確認時的檔案不同，程式會回報位置並保留可用備份。
- 程式無遙測、廣告、更新服務或背景連線。原生選檔器可能列出 Windows 已設定的網路位置。清單驗證本身僅開啟本機根目錄內符合限制的項目。

## 建置與測試

使用 Rust stable 的 x86_64-pc-windows-msvc 工具鏈，最低 Rust 1.95。v0.4.0 固定使用 Cargo.lock 中的 Slint 1.19.1、RustCrypto 與 BLAKE3 版本。建置環境需有 MSVC C++ 工具及 Windows SDK。

```powershell
cargo build --locked --release
cargo fmt --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo test --locked --release over_four_gib_against_powershell_get_file_hash -- --ignored --nocapture
cargo audit
cargo deny --locked check licenses
```

封裝 Portable ZIP 與 MSI 另需 Python、WiX 7.0.1 與 WixToolset.UI.wixext 7.0.1。授權條文資料夾須含 MIT.txt、Apache-2.0.txt、MS-RL.txt 等 SPDX 條文，可用 `-LicensesDir` 指定，或設定環境變數 `HASHTOOLS_LICENSES_DIR`。產物輸出到 `dist/v<版本>-rc-<時間>`。

```powershell
pwsh -File scripts/package.ps1 -LicensesDir <授權條文資料夾>
```

本版預先建置的 Portable ZIP 使用 Rust 1.100.1，並附上第三方元件版本及授權聲明。

## 授權

Hash Tools 自有原始碼與原創應用程式圖示採 MIT 授權，向量原稿為 assets/hash-tools.svg。Slint 桌面執行元件採免權利金授權 2.0，署名顯示於「設定與關於」。第三方版本與條款隨 Portable ZIP 提供。相關說明見 [LICENSE](LICENSE) 與 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。
