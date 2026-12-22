# 第三方元件授權

Hash Tools 自有原始碼採 MIT 授權。Windows x64 版本內含由 Rust、Slint 與其相依套件建置的程式碼。完整元件版本、授權條件及原始聲明隨候選版置於 licenses 資料夾。

- Slint 1.19.1 依 Slint Royalty-free Desktop, Mobile, and Web Applications License 2.0 整合，官方署名位於「設定與關於」。
- MD5、SHA-1、SHA-2、SHA-3、Keccak 與 Digest 由 RustCrypto 提供，各套件採 MIT 或 Apache-2.0 雙授權。
- BLAKE3 由 BLAKE3 團隊提供，可選擇 CC0-1.0、Apache-2.0 或 Apache-2.0 WITH LLVM-exception 授權。
- Windows 系統 API 與系統字型由作業系統提供。
- MSVC C 執行階段採靜態連結。套件未附獨立的 VC++ Redistributable、CRT 動態連結程式庫、Windows SDK 或字型檔。Microsoft 元件適用原廠條款。 [Microsoft Visual Studio 授權目錄](https://visualstudio.microsoft.com/license-terms/) [官方再散布清單](https://learn.microsoft.com/en-us/visualstudio/releases/2026/redistribution)
- MSI 內含 WiX 7.0.1 標準安裝介面，適用 Microsoft Reciprocal License。安裝程式不含其他自訂動作元件。 [WiX 7.0.1 原始碼](https://github.com/wixtoolset/wix/tree/v7.0.1)
