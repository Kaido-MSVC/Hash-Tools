# Hash Tools

Hash Tools 是 Windows x64 的離線雜湊計算與驗證工具，介面採台灣繁體中文。v0.1.0 以 Windows 11 x64 為驗收平台。

## 下載 v0.1.0

- [Portable ZIP](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.1.0/Hash-Tools-0.1.0-x64-Portable.zip)
- [MSI 安裝程式](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.1.0/Hash-Tools-0.1.0-x64.msi)
- [SHA256SUMS.txt](https://github.com/Kaido-MSVC/Hash-Tools/releases/download/v0.1.0/SHA256SUMS.txt)
- [發布說明](https://github.com/Kaido-MSVC/Hash-Tools/releases/tag/v0.1.0)

## 使用方式

| 工作 | 操作 |
| --- | --- |
| **雜湊計算** | 新增或拖入檔案、資料夾，選擇演算法，再開始計算。勾選「包含子資料夾」可遞迴掃描。選擇結果列即可查看完整雜湊值或複製。 |
| **雜湊比對** | 選擇來源檔案並貼上預期雜湊值。程式依長度與十六進位字元辨識演算法，忽略前後空白與英文字母大小寫。 |
| **檔案比對** | 選擇檔案 A、B 及演算法。結果會列出兩檔的大小與雜湊值。 |
| **匯出校驗清單** | 清單上的檔案全數計算完成後，選擇來源檔案的共同上層資料夾。每種演算法各輸出一份 UTF-8 清單，檔名依序為 MD5SUMS.txt、SHA1SUMS.txt、SHA256SUMS.txt、SHA512SUMS.txt。覆寫既有清單時需確認。 |
| **驗證與報告** | 選擇校驗清單及其相對路徑所對應的本機資料夾。選擇結果列可查看詳細資訊，完成後可匯出 UTF-8 文字報告。 |
| **設定與關於** | 設定外觀、預設演算法、雜湊值大小寫、資料夾遞迴及記住上次使用的資料夾。可查看版本與授權。 |

預設使用 SHA-256。MD5 與 SHA-1 適合舊格式相容。安全性驗證請使用由可信管道取得的 SHA-256 或 SHA-512 預期值。檔案大小與雜湊值一致，代表這些比對項目一致。判定兩檔逐位元組相同須另作內容比對。

## 安裝

- **MSI** 預設安裝到目前使用者的 %LOCALAPPDATA%\Hash Tools App。可在安裝位置頁瀏覽資料夾或輸入具有寫入權限的路徑，升級時預設沿用上次的安裝位置。若升級時改選位置，安裝程式只清理舊位置的安裝檔，會保留其他檔案。新版安裝完整寫入後，才移除舊版產品登錄。首次安裝會檢查是否與同名檔案或捷徑衝突。在功能選擇頁可啟用「建立桌面捷徑」，在完成頁可選擇立即啟動。
- **Portable ZIP** 解壓縮整個資料夾後執行 HashTools.exe。程式與授權文件都在解壓縮後的資料夾中，設定保存在目前使用者的 %LOCALAPPDATA%\Hash Tools。解除安裝會保留該設定資料夾。
- `SHA256SUMS.txt` 列出兩份下載附件和 Portable ZIP 解壓後 `Hash-Tools/HashTools.exe` 的 SHA-256。

## 安全性及相容性

- 雜湊從唯讀控制代碼串流計算。作業以 1 MiB 緩衝區分批讀取。取消會在目前的同步讀取返回後生效。
- 清單驗證支援 GNU untagged 的空格與星號標記，兩者均以檔案原始位元組計算。支援 UTF-8 BOM、LF 與 CRLF 清單，以及空行和以 # 開頭的註解。
- 驗證資料夾限本機磁碟。清單項目禁止絕對與 UNC 路徑、上層穿越、替代資料流、裝置保留名稱、符號連結、重新解析點與多硬連結檔案。
- 單份校驗清單上限為 16 MiB、20,000 行、每行 16 KiB。每個相對路徑最多 128 層。批次最多列入 20,000 個檔案，資料夾掃描會略過重新解析點。
- 匯出清單時請選擇所有來源都位於其下的本機資料夾。若來源跨磁碟，請分批產生相對路徑清單。匯出的雜湊值代表計算當下所讀取的內容。
- 請在自己控制的目錄匯出報告與清單。覆寫前會複查目標，替換時透過 Windows 建立原檔備份。具目錄修改權的其他程序仍可能在最後一次複查後換入同名檔案。若備份與確認時的檔案不同，程式會回報位置並保留可用備份。
- MSI 若在新版安裝完成後移除舊版時遭遇失敗，Windows Installer 可能保留兩筆產品登錄。
- 程式無遙測、廣告、更新服務或背景連線。原生選檔器可能列出 Windows 已設定的網路位置。清單驗證本身僅開啟本機根目錄內符合限制的項目。

## 建置與測試

使用 Rust stable 的 x86_64-pc-windows-msvc 工具鏈，最低 Rust 1.95。v0.1.0 固定使用 Cargo.lock 中的 Slint 1.19.1 與 RustCrypto 版本。建置環境需有 MSVC C++ 工具及 Windows SDK。

```powershell
cargo build --locked --release
cargo fmt --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo test --locked --release over_four_gib_against_powershell_get_file_hash -- --ignored --nocapture
cargo audit
cargo deny --locked check licenses
```

v0.1.0 封裝使用 Rust 1.100.0、WiX 7.0.0、同版 WixToolset.UI.wixext、Python 3 及 D:\licenses 的授權條文。已下載鎖定相依後，在專案根目錄執行下列命令，輸出位於 dist。

```powershell
.\scripts\package.ps1
```

## 授權

Hash Tools 自有原始碼與原創應用程式圖示採 MIT 授權，向量原稿為 assets/hash-tools.svg。Slint 桌面執行元件採免權利金授權 2.0，署名顯示於「設定與關於」。第三方版本與條款隨安裝版及免安裝版提供。相關說明見 [LICENSE](LICENSE) 與 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。
