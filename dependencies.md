# 相依套件更新紀錄

## 2026-12-22（v0.4.0，未發布）

實際工具鏈：rustc 1.100.1、cargo 1.100.1、stable-x86_64-pc-windows-msvc。專案最低 Rust 版本維持 1.95，blake3 1.8.9 未宣告 rust-version，已用 1.85.0 實際編譯通過。整個專案已用 1.95.0 通過 cargo check --all-targets。

| 套件 | 舊版 | 新版 | 類型 | 原因 |
| --- | --- | --- | --- | --- |
| blake3 | 無 | 1.8.9 | 直接，新增 | 提供 BLAKE3。使用預設 features，未開啟 rayon 與 mmap。授權為 CC0-1.0、Apache-2.0 或 Apache-2.0 WITH LLVM-exception 擇一。 |
| constant_time_eq | 無 | 0.6.2 | 間接，新增 | blake3 的相依套件。 |

Keccak-256 使用既有的 sha3 0.12.0，沒有新增套件。其餘鎖定版本不變。

`cargo audit` 沒有漏洞通報，停止維護警告仍是下節列出的 7 項。

## 2026-12-17（v0.3.0，未發布）

實際工具鏈：rustc 1.100.1、cargo 1.100.1、stable-x86_64-pc-windows-msvc。專案最低 Rust 版本維持 1.95。

| 套件 | 舊版 | 新版 | 類型 | 原因 |
| --- | --- | --- | --- | --- |
| sha2 | 0.11.2 | 0.11.3 | 直接 | 0.11.2 已從 crates.io 撤回。新版修正 AArch64 與 RISC-V 後端。 |
| sha3 | 無 | 0.12.0 | 直接，新增 | 提供 SHA3-256（FIPS 202），與現有套件共用 digest 0.11。 |
| keccak | 無 | 0.2.2 | 間接，新增 | sha3 的相依套件。 |
| sponge-cursor | 無 | 0.1.0 | 間接，新增 | sha3 的相依套件。 |
| serde_json | 1.0.154 | 1.0.157 | 間接 | 修正 RUSTSEC-2026-0649、RUSTSEC-2026-0650、RUSTSEC-2026-0659。 |
| serde、serde_core、serde_derive | 1.0.229 | 1.0.230 | 間接 | 舊版已撤回。 |
| pin-project-lite | 0.2.18 | 0.2.19 | 間接 | 舊版已撤回。 |
| owned_ttf_parser | 0.25.1 | 0.25.3 | 間接 | 舊版已撤回。Windows 版本不會編譯此套件。 |

### 未更新

- windows-sys：最新版為 0.101.0，屬不相容版本，決定維持 0.61.2。

### 停止維護警告

`cargo audit` 列出 7 項，都是間接相依，沒有漏洞通報，本次不更新。來源都是 Slint 1.19.1。

| 套件 | RUSTSEC 編號 | 帶入的直接相依 | 路徑 | Windows 建置 |
| --- | --- | --- | --- | --- |
| bincode 2.0.1 | RUSTSEC-2025-0141 | slint、slint-build | i-slint-compiler → typed-index-collections（未啟用的選用相依） | 不編譯，僅列於 Cargo.lock |
| chrono 0.4.45 | RUSTSEC-2026-0543 | slint | i-slint-core | 編入程式 |
| pin-utils 0.1.1 | RUSTSEC-2026-0441 | slint、slint-build | slint-macros、slint-build → spin_on | 僅建置時使用 |
| ttf-parser 0.25.1 | RUSTSEC-2026-0192 | slint | winit → sctk-adwaita → ab_glyph → owned_ttf_parser | 不編譯 |
| zbus_names 4.3.5 | RUSTSEC-2026-0371 | slint | i-slint-backend-winit → zbus | 不編譯 |
| zvariant 5.15.1 | RUSTSEC-2026-0370 | slint | i-slint-backend-winit → zbus | 不編譯 |
| zvariant_derive 5.15.1 | RUSTSEC-2026-0372 | slint | i-slint-backend-winit → zbus → zvariant | 不編譯 |
