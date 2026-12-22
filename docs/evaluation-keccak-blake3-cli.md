# Keccak-256、BLAKE3、CLI 與新版 Rust 特性評估

- 評估日期：2026-12-20
- 評估基準：v0.3.0，commit `4fc3f27`
- 範圍：只做評估，未修改原始碼、Cargo.toml 與 Cargo.lock

## 結論

| 項目 | 可行性 | 工作量 | 建議 |
| --- | --- | --- | --- |
| Keccak-256 | 高 | M（含下述 64 字元辨識的調整） | 做。使用現有的 `sha3 0.12.0`，不新增依賴 |
| BLAKE3 | 高 | S（接在 Keccak-256 之後） | 做。使用 `blake3`，先不開 `rayon` 與 `mmap` |
| CLI | 可行，需先重構 | L | 做。同一套件內新增 lib 與第二個執行檔 |
| 新版 Rust 特性 | 大多已到位 | S | 維持 edition 2024 與 MSRV 1.95，不做全面改寫 |

三個影響設計的重點：

1. **四種演算法的雜湊值長度相同。** SHA-256、SHA3-256、Keccak-256、BLAKE3-256 都是 64 個十六進位字元。困難不在計算，而在自動辨識與清單驗證。
2. **同一個執行檔兼作 GUI 與 CLI 不適合腳本使用。** 實測 PowerShell 直接執行 GUI 子系統的程式時不會等待，也取不到結束代碼。
3. **專案已是 edition 2024，也已使用 let chains。** 「升 edition」這一層沒有剩餘工作。

工作量定義：S 為少數檔案的局部修改，M 為跨多個模組並需調整既有行為，L 為結構重構加上新介面與封裝變更。

## 1. 現況摘要

### 工具鏈與版本

| 項目 | 現況 |
| --- | --- |
| 本機工具鏈 | rustc 1.100.1、cargo 1.100.1、`stable-x86_64-pc-windows-msvc` |
| edition／MSRV | 2024／1.95 |
| `rust-toolchain.toml` | 無，使用 rustup 預設工具鏈 |
| 編譯旗標 | `.cargo/config.toml` 設定 `+crt-static` |
| GUI | Slint 1.19.1，winit 後端，軟體算繪 |
| 雜湊 | `digest 0.11.3`、`md-5 0.11.0`、`sha1 0.11.0`、`sha2 0.11.3`、`sha3 0.12.0`（間接依賴 `keccak 0.2.2`） |
| CLI 相關直接依賴 | 無 |
| 執行檔大小 | `HashTools.exe` 16,229,888 位元組 |

基準檢查（建置輸出放在專案外的暫存資料夾）：clippy `-D warnings` 通過。測試 20 個通過、3 個略過（需手動執行的大檔與符號連結測試）。

本機另有 1.85.0 工具鏈，沒有 1.95，因此本次未實際以 1.95 編譯驗證宣告的 MSRV。

### 架構

專案是單一 binary crate，沒有 lib target。

| 檔案 | 職責 |
| --- | --- |
| `src/hashing.rs` | `Algorithm` 與 `Hasher` 兩個 enum，以 `match` 分派，不使用 trait 物件。`hash_file` 負責串流計算 |
| `src/jobs.rs` | 資料夾掃描、背景工作、進度事件 |
| `src/manifest.rs` | GNU 清單的解析、驗證、匯出，以及安全覆寫 |
| `src/scope.rs` | 限制在指定資料夾內開檔，阻擋連結與重新解析點 |
| `src/settings.rs` | 偏好設定，以演算法名稱保存預設值 |
| `src/i18n.rs` | 三種語言的訊息 |
| `src/app.rs`、`ui/main.slint` | GUI |

- **讀取**：以 1 MiB 緩衝區串流讀取。一次讀取會依序更新所有選取的演算法。開檔時只允許其他程式讀取，前後比對檔案大小與修改時間。
- **執行緒**：每個工作一條背景執行緒，以 mpsc 回報，進度最短間隔 80 毫秒，以 `AtomicBool` 取消。檔案逐一處理，不平行。
- **與 Slint 的耦合**：核心模組中只有 `i18n.rs` 直接依賴 Slint（`LocalizedText` 轉換與 `select_catalog`）。這是抽出共用核心時的主要障礙，範圍不大。

### SHA3-256 的實作方式與新增演算法的修改點

SHA3-256 在 v0.3.0（commit `089ceed`）加入，使用 `sha3 0.12.0` 的 `Sha3_256`。新增演算法會動到：

| 位置 | 修改內容 |
| --- | --- |
| `src/hashing.rs` | `Algorithm`、`ALL`、`index`、`name`、`manifest_name`、`candidates`、`for_list`，以及 `Hasher` 的三個 `match` |
| `src/app.rs:660` | `identify_expected` 的辨識提示 |
| `src/app.rs:740` | `run_batch` 的核取方塊對應 |
| `src/app.rs:1102` | `set_default` |
| `src/manifest.rs:206` | 驗證不一致時的 SHA3-256 備援 |
| `ui/main.slint` | 屬性、核取方塊、計算按鈕的啟用條件、兩個下拉選單、說明文字 |
| `translations/*/hash-tools.po` | 兩種語言的對應字串 |
| `src/tests.rs` | `EMPTY` 與 `ABC` 向量、64 字元辨識、清單檔名、大檔比對 |
| 文件 | README、CHANGELOG、dependencies.md、THIRD-PARTY-NOTICES.md |

設定檔以名稱保存演算法，格式不用改。

**三個編譯器不會提醒的陷阱：**

- `run_batch` 以 `zip` 配對演算法與核取方塊。漏加新的 getter 時，`zip` 會直接截短，新演算法勾選後不會計算，也沒有錯誤。
- `identify_expected` 以 `[first, second, ..]` 比對，候選變成四個時只會顯示前兩個。
- 下拉選單的順序須與 `index()` 一致，否則會選到別的演算法。

建議在動工時把前兩處改為資料驅動或固定長度陣列，讓遺漏變成編譯錯誤或測試失敗。

## 2. Keccak-256

### crate 選擇

| | `sha3 0.12.0`（建議） | `tiny-keccak 2.0.2` |
| --- | --- | --- |
| 專案是否已使用 | 是 | 否 |
| Keccak-256 | 有 `Keccak256`，不需開啟 feature | 需開啟 `keccak` feature |
| API | 與現有程式相同的 `Digest` | 自有的 `Hasher` trait |
| 最近發布 | 2026-05-15，為目前最新版 | 2020-04-01 |
| 本次增加 | 約 2 KB，不新增套件 | 新增 `tiny-keccak` 與 `crunchy` |

鎖定版本的原始碼（`sha3-0.12.0/src/lib.rs` 第 142、143、158 行）確認 `Keccak256` 使用 padding 0x01，SHA3 系列使用 0x06。兩者速度實測相同。

同一個 crate 另有 `Keccak256Full`，那是輸出 200 位元組的 CryptoNight 變體，不可誤用。

### 64 字元的辨識與驗證

這是本項的主要工作。建議如下：

| 情境 | 建議行為 |
| --- | --- |
| 雜湊比對 | 同時檢查四種 64 字元演算法，顯示相符者 |
| 清單檔名可辨識 | 直接使用該演算法，不做備援。延續目前 SHA3-256 清單的行為 |
| 清單檔名無法辨識 | 先用 SHA-256。不一致時**只重讀一次**，同時計算其餘三種，相符則通過並註明演算法 |
| CLI 指定 `--algo` | 只用指定的演算法，不做備援 |

- **比對成本**：依第 3 節的實測速度推算，雜湊比對每 GiB 約從 7.0 秒增至 9.9 秒，增加的部分幾乎都來自 Keccak-256。
- **檔名判斷**：目前只要檔名含有 `sha3256` 就算符合。加入更多名稱後，`blake3-1.8.9.zip.sha256` 這類檔名會誤判。建議先看副檔名（`.sha256`、`.sha3-256`、`.keccak256`、`.blake3`、`.b3`），再看檔名主體。
- **清單檔名**：建議 `KECCAK256SUMS.txt` 與 `BLAKE3SUMS.txt`。

### 避免與 SHA3-256 混淆

- 畫面一律顯示「Keccak-256（以太坊）」，SHA3-256 維持原名。不要使用「SHA3（Keccak）」之類的名稱。
- 設定檔與清單使用固定識別名稱 `Keccak-256`，與畫面標籤分開。
- 比對相符時必須顯示實際演算法名稱。
- 測試需明確斷言同一輸入的 Keccak-256 與 SHA3-256 結果不同。

### 版面風險

「計算」頁的核取方塊與「包含子資料夾」在同一列，視窗最小寬度為 745 px。從五個增為七個後可能放不下，日文介面的風險較高。建議改為兩列，並在最小視窗尺寸下檢查三種語言。

### 測試向量

| 輸入 | Keccak-256 |
| --- | --- |
| 空字串 | `c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470` |
| `abc` | `4e03657aea45a94fc7d47ba826c8d667c0d1e6e33a64a036ec44f58fa12d6c45` |
| `The quick brown fox jumps over the lazy dog` | `4d741b6f1eb29cb2a9b9911c82f56fa8d73b04959d3d9d222895df6c0b28aa15` |

以上由 `sha3 0.12.0` 實際算出，也是廣泛流傳的公開值，本次未另行對照官方文件。對照組：`abc` 的 SHA3-256 是 `3a985da7…1431532`，空字串是 `a7ffc6f8…f8434a`，兩者已在現有測試中。

### 工作量與風險

- 工作量：**M**。計算部分只有幾行，其餘是辨識邏輯、清單驗證、UI、翻譯與測試。
- 降版相容：把 Keccak-256 或 BLAKE3 設為預設後降回 v0.3.0，舊版無法辨識，所有設定會還原為預設值。與 v0.3.0 CHANGELOG 已記載的情況相同，需再次註明。

## 3. BLAKE3

### crate 與 features

| 項目 | 結果 |
| --- | --- |
| 最新版 | 1.8.9（2026-12-01） |
| MSRV | 未在 manifest 宣告。該版使用 edition 2024，至少需要 1.85，低於專案的 1.95 |
| 授權 | `CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception`，現有 `deny.toml` 已允許 |
| 預期新增的鎖定套件 | `blake3` 與 `constant_time_eq 0.6.2`，其餘依賴已在 lockfile |
| SIMD | 預設在執行時偵測 CPU，自動使用 SSE2 到 AVX-512。不需要額外旗標，舊 CPU 也能執行 |
| Windows 建置 | 使用 MSVC 時會編譯隨附的組合語言檔，需要 MSVC 建置工具。專案本來就需要 |

建議寫法：

```toml
blake3 = "=1.8.9"
```

### 效能實測

測試條件：1 GiB 隨機資料，已在系統快取，取三次最佳值。CPU 為 6 核心 Intel（Family 6 Model 158），沒有 SHA 指令集加速的跡象。結果含讀檔時間。

| 演算法 | 秒 | GiB/s |
| --- | ---: | ---: |
| 只讀檔 | 0.159 | 6.28 |
| MD5 | 1.806 | 0.55 |
| SHA-1 | 1.756 | 0.57 |
| SHA-256 | 4.389 | 0.23 |
| SHA-512 | 1.911 | 0.52 |
| SHA3-256 | 2.770 | 0.36 |
| Keccak-256 | 2.770 | 0.36 |
| **BLAKE3，單執行緒，1 MiB 緩衝區** | **0.429** | **2.33** |
| BLAKE3 `update_rayon`，1 MiB | 0.286 | 3.49 |
| BLAKE3 `update_rayon`，8 MiB | 0.263 | 3.80 |
| BLAKE3 `update_mmap_rayon` | 0.265 | 3.77 |

單執行緒的 BLAKE3 已比 SHA-256 快約 10 倍，也接近一般 SATA SSD 到中階 NVMe 的讀取速度。未快取的大檔通常受磁碟限制，多執行緒的差距會更小。

### 是否開啟 rayon 與 mmap

| 選項 | GUI 回應性 | 記憶體 | 其他影響 |
| --- | --- | --- | --- |
| 預設（建議） | 工作在背景執行緒，只使用一個核心 | 沿用 1 MiB 緩衝區 | 進度、取消、變更偵測都不變 |
| `rayon` | 計算時占用所有核心，軟體算繪的介面可能變慢 | 每核心一條執行緒 | 可沿用現有迴圈，之後要加很容易 |
| `mmap` | 整個檔案一次呼叫，無法回報進度或取消 | 使用位址空間與系統快取 | 見下方 |

**不建議使用 mmap**，原因有三：

- API 只接受路徑，會重新開檔，繞過 `scope.rs` 以控制代碼建立的資料夾限制與共用模式。
- 無法與其他演算法共用一次讀取。
- 映射期間若發生讀取錯誤，Windows 會引發結構化例外並終止程式，而不是回傳可處理的錯誤。卸除式磁碟的風險較高。

官方文件也提醒，多執行緒在傳統硬碟上可能因同時讀取而變慢，且 Windows 的情況較明顯。

日後若需要提速，優先考慮只開 `rayon` 並保留現有讀取迴圈。實測已能取得大部分效益。

### 執行檔大小

以最小測試程式量測（release、`+crt-static`、`strip = "debuginfo"`）：

| 組合 | 增加量 |
| --- | ---: |
| Keccak-256 | 約 2 KB |
| BLAKE3 預設 | 約 61 KB（約為現有執行檔的 0.4%） |
| BLAKE3 加 `rayon` 與 `mmap` | 約 171 KB |

`rayon` 與 `memmap2` 已在目前的 Windows 依賴圖中，實際增加量可能低於上表。

### 輸出長度

固定使用 256 位元。XOF 與 keyed mode 先不做：

- 可變長度輸出會打破「以長度辨識演算法」的前提。
- keyed mode 需要金鑰輸入與保管介面，超出檔案校驗的用途。

### 測試向量

| 輸入 | BLAKE3-256 |
| --- | --- |
| 空字串 | `af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262` |
| `abc` | `6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85` |
| 官方樣式，1024 位元組 | `42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7` |
| 官方樣式，1025 位元組 | `d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444` |
| 官方樣式，102400 位元組 | `bc3e3d41a1146b069abffad3c0d44860cf664390afce4d9661f7902e7943e085` |

官方樣式是從 0 到 250 循環的位元組。1024 與 1025 跨越 BLAKE3 的 chunk 邊界，值得保留。`blake3 1.8.9` 已通過官方 `test_vectors.json` 全部 35 組的 256 位元雜湊值。

工作量：**S**，前提是 Keccak-256 階段已處理好 64 字元的辨識。

## 4. CLI 模式

### 架構方案

| | (a) 同一個 exe 用參數切換 | (b) 同一套件新增 lib 與第二個 bin | (c) workspace：core、gui、cli |
| --- | --- | --- | --- |
| 主控台行為 | 有根本問題，見下方 | 正常 | 正常 |
| 重構量 | 小 | 中 | 中至大 |
| CLI 是否連結 Slint | 是 | 否，但建置時仍會編譯 | 否 |
| 依賴隔離 | 無 | 共用一份 Cargo.toml | 完整 |
| 封裝腳本 | 幾乎不用改 | 加入第二個 exe | 另需改寫路徑與授權彙整 |

#### 方案 (a) 的問題

Release 版使用 `windows_subsystem = "windows"`。以相同設定的測試程式在 PowerShell 7 實測，程式執行 400 毫秒後印出文字並以代碼 3 結束：

| 執行方式 | shell 是否等待 | 結束代碼 |
| --- | --- | --- |
| 直接執行 | 否 | 取不到 |
| `$o = & app.exe` | 否。管線提早關閉，`println!` 觸發 panic | 取不到 |
| `app.exe \| Out-String` | 是 | 3 |
| `Start-Process -Wait -PassThru` | 是 | 3 |

`AttachConsole` 只能接上主控台輸出，無法讓 shell 等待。反過來改為 console 子系統，雙擊 GUI 時會閃出主控台視窗。結論是不採用。

#### 建議：方案 (b)

```text
src/lib.rs             hashing、manifest、scope、scan、i18n
src/main.rs            GUI（app、jobs、settings、Slint 產生的程式碼）
src/bin/hashsum.rs     CLI
```

以個人工具的規模，(b) 已能取得 (c) 的主要好處。(c) 另有一項實際成本：`scripts/licenses.py` 從 `resolve.root` 走訪依賴，虛擬 workspace 沒有 root，必須改寫。核心一旦抽成 lib，日後要改成 (c) 也不困難。

(b) 的限制是 `clap` 會列入整個套件的依賴與授權清單，但不會連結進 GUI。

CLI 檔名暫定 `hashsum.exe`。Windows 檔名不分大小寫，不可使用 `hashtools.exe`，否則會與 `HashTools.exe` 衝突。

### 參數解析

| | `clap 4.6.10`（建議） | `lexopt 0.3.2` |
| --- | --- | --- |
| MSRV | 1.85 | 未宣告 |
| 說明、子命令、列舉值驗證 | 內建 | 自行撰寫 |
| 大小 | 約 502 KB。關閉色彩與拼字建議後約 438 KB | 未量測 |
| 參數錯誤 | 結束代碼 2 | 自行處理 |

專案沒有其他 CLI 依賴。CLI 是獨立執行檔，大小影響有限，因此建議 `clap` derive，並關閉預設 features：

```toml
clap = { version = "=4.6.10", default-features = false, features = ["std", "derive", "help", "usage", "error-context"] }
```

### 指令設計草案

```text
hashsum sum   [-a <演算法>]... [-r] [--format gnu|json] [--upper] [-o <檔案>] <路徑|->...
hashsum check [-a <演算法>] [--base <資料夾>] [--quiet] [--format text|json] <清單>
```

| 主題 | 設計 |
| --- | --- |
| 演算法 | `md5`、`sha1`、`sha256`（預設）、`sha512`、`sha3-256`、`keccak256`、`blake3`。`-a` 可重複 |
| 與 GUI 設定的關係 | CLI 不讀取 GUI 的偏好設定，確保腳本結果固定 |
| 多檔 | 任一檔案失敗時繼續處理其餘檔案，最後回傳 1 |
| 萬用字元 | `cmd` 與 PowerShell 不會替外部程式展開，需由 CLI 處理。先檢查是否有同名檔案，沒有才展開，避免誤解 `[0001].txt` 這類檔名。可用 `glob 0.3.4` |
| 遞迴 | `-r`，沿用現有掃描的上限與略過重新解析點的規則 |
| stdin | 路徑為 `-`，輸出名稱也是 `-` |
| GNU 格式 | `<雜湊> *<相對路徑>`，與 GUI 匯出相同，以 `/` 分隔。一次只允許一種演算法，因為此格式無法標示演算法 |
| JSON | 一個物件，含 `schema` 版本、檔名、大小、各演算法雜湊值與錯誤。需要 `serde_json`，專案目前僅間接使用 |
| 輸出分流 | 結果寫到 stdout，錯誤與進度寫到 stderr |
| 語言 | 說明與訊息使用英文，JSON 欄位不翻譯 |

`--check` 以子命令 `check` 提供，也可另外接受 `-c` 作為別名。

#### 結束代碼

| 代碼 | 意義 |
| --- | --- |
| 0 | 全部成功 |
| 1 | 有任何不一致、檔案不存在、讀取失敗、格式錯誤或已阻擋 |
| 2 | 參數錯誤（與 `clap` 預設一致） |

格式錯誤的行也算失敗。這比 GNU `sha256sum` 的預設行為嚴格，但較適合腳本。

#### 與 sha256sum 的差異

- 現有驗證會阻擋絕對路徑、`..`、UNC 路徑、網路磁碟與多硬連結檔案。CLI 建議沿用，並寫入說明。因此產生清單時，若檔案不在目前資料夾之下，應顯示警告。
- `Root::open` 只接受完整的本機磁碟路徑，CLI 需先把 `--base` 轉為正規路徑。
- 掃描結果是 `\\?\C:\…` 形式，輸出前需還原為使用者輸入的相對路徑。
- Windows PowerShell 5.1 的 `>` 會寫出 UTF-16，現有解析器只接受 UTF-8。建議提供 `-o` 直接寫出 UTF-8 檔案，並沿用現有的安全覆寫。

### 重構範圍

1. 建立 `lib.rs`，移入 `hashing`、`manifest`、`scope`、`i18n`。
2. 把 `i18n.rs` 的 `LocalizedText` 轉換與 `select_catalog` 移到 GUI。
3. 把 `scan_paths` 從 `jobs.rs` 抽成 `scan.rs`。
4. 從 `hash_file` 抽出以 `Read` 為輸入的內層迴圈，供 stdin 使用。現有的檔案大小與修改時間檢查留在外層。
5. 把跨 crate 使用的 `pub(crate)` 改為 `pub`。專案啟用了 `missing_debug_implementations`，部分型別需補上 `Debug`。
6. 讓 `Counts` 提供「是否全部通過」的查詢，供結束代碼使用。

`jobs.rs` 的背景執行緒與事件留在 GUI。CLI 直接呼叫核心函式。

### 封裝影響

- `package.ps1`：複製第二個 exe，並列入 SHA256SUMS。
- `package-msi.ps1`：檔案清單與 EXE 雜湊檢查目前只處理一個 exe。
- `hash-tools.wxs`：新增元件。是否把安裝資料夾加入 PATH 需由你決定。
- 圖示與版本資源透過 `rustc-link-arg-bins` 連結，會自動套用到兩個 exe，檔案說明文字需確認是否適合 CLI。

工作量：**L**。

## 5. 新版 Rust 特性

穩定狀態以官方 `RELEASES.md` 與 Rust Reference 為準。

### 第一層：升 edition 與 MSRV

| 項目 | 評估 |
| --- | --- |
| edition | 已是 2024，這是目前最新的 edition。不需升級 |
| `cargo fix --edition` | 沒有遷移目標，不需要執行 |
| MSRV 1.95 | 已滿足所有建議依賴：`clap` 1.85、`sha3` 1.85、`glob` 1.63。`keccak` 最新版 0.2.4 需要 1.89，也符合 |
| 升至 1.100 | 沒有功能上的需要。唯一好處是能使用下表的小幅簡化，代價是自行建置者需要更新的工具鏈 |

**建議維持 1.95。** 程式由你以最新 stable 建置，執行檔使用者不受 MSRV 影響，因此升級的風險很低，但效益也低。

### 第二層：改寫程式碼

| 特性 | 穩定版本 | 在本專案的用途 | 判斷 |
| --- | --- | --- | --- |
| let chains | 1.88（edition 2024） | `app.rs` 與 `manifest.rs` 已使用 4 處 | 已採用 |
| match 的 `if let` guard | 1.95 | 目前沒有適合的位置 | 新程式碼視情況使用 |
| `assert_matches!` | 1.96 | `tests.rs` 有 10 處 `assert!(matches!(…))`，失敗時看不到實際值 | **有實益**，但需 MSRV 1.96，且型別要實作 `Debug`。可等下次調整 MSRV 時一併處理 |
| `str::trim_prefix`／`trim_suffix` | 1.100 | `manifest.rs:305` 起的 3 處 `strip_…().unwrap_or(text)` | 只是改寫法 |
| `Option::map_or_default` | 1.98 | `app.rs` 的 2 處 `.map(…).unwrap_or_default()` | 只是改寫法 |
| `core::mem::DropGuard` | 1.100 | `Running` 已有清楚的 `Drop` 實作 | 無實益 |
| `File::lock` | 1.89 | 現有的 `share_mode` 在開檔時就生效，較符合需求 | 不採用，會削弱保護 |
| `array_windows`、`as_chunks`、`strict_*`、`cfg_select!` | 1.88 至 1.95 | 沒有對應需求 | 不採用 |

CLI 會用到的 `std::process::ExitCode` 與 `std::io::IsTerminal` 早已穩定，不受 MSRV 影響。

注意：`manifest.rs:76` 會去掉 `./` 或 `.\` 其中一個。若改為連續呼叫兩次 `trim_prefix`，`./.\a` 的結果會不同，不可直接替換。

**整體建議：** 不另立改寫階段。真正值得做的改善與語言版本無關，也就是第 1 節提到的 `zip` 與切片比對陷阱，應在 Keccak-256 階段處理。這也符合你平常「只升標準、不套新特性」的做法。

## 6. 實作順序與里程碑

| 階段 | 內容 | 工作量 | 驗收方式 |
| --- | --- | --- | --- |
| M1 辨識整理 | 候選清單支援兩個以上演算法、檔名判斷改為先看副檔名、備援改為單次重讀、消除 `zip` 陷阱 | S | 既有測試全數通過，v0.3.0 行為不變 |
| M2 Keccak-256 | 計算、UI、翻譯、清單 | S 至 M | 測試向量、與 SHA3-256 結果不同、三種語言在最小視窗下無截斷 |
| M3 BLAKE3 | 新增依賴、UI、清單、授權 | S | 測試向量、`cargo audit`、`cargo deny` |
| 發布 v0.4.0 | 封裝與文件 | S | 現有發布流程 |
| M4 抽出 lib | 第 4 節的重構，不改行為 | M | 既有測試全數通過，GUI 手動檢查主要流程 |
| M5 CLI | `sum`、`check`、結束代碼、JSON | M | CLI 整合測試，與 GUI 匯出的清單互相驗證 |
| 發布 v0.5.0 | 兩個 exe 的封裝與 MSI | M | Portable 與 MSI 的安裝、升級、移除 |

M1 到 M3 與 M4 之後互相獨立，可先發布 v0.4.0，再決定是否做 CLI。M1 單獨計算後，Keccak-256 本身的工作量會降低，兩者合計為第 2 節所列的 M。

## 7. 測試計畫

| 範圍 | 內容 |
| --- | --- |
| 測試向量 | 擴充現有 `EMPTY` 與 `ABC` 陣列，加入 BLAKE3 的 1024 與 1025 位元組向量 |
| 混淆防護 | 同一輸入的 Keccak-256 與 SHA3-256 不同。貼上四種 64 字元雜湊值時，都能回報正確名稱 |
| 清單 | 四種演算法匯出後再驗證、改名後的備援說明、`blake3-1.8.9.zip.sha256` 以 SHA-256 驗證 |
| 大檔 | 沿用需手動執行的 1 GiB 與 4 GiB 測試 |
| 設定 | 新演算法名稱可保存並讀回 |
| CLI | 空檔、stdin、萬用字元、`-r`、JSON 可解析 |
| CLI 結束代碼 | 成功 0、不一致 1、檔案不存在 1、參數錯誤 2 |
| 安全回歸 | CLI 的 `check` 仍會阻擋 `..`、絕對路徑與連結 |

現有大檔測試以 PowerShell 或 .NET 的結果作為對照，但 `Get-FileHash` 不支援 Keccak-256 與 BLAKE3。測試迴圈需略過這兩種，或改用預先以獨立工具（例如 `b3sum`）算出的固定值。

## 8. 風險與待決定事項

### 主要風險

| 風險 | 程度 | 因應 |
| --- | --- | --- |
| 使用者混淆 Keccak-256 與 SHA3-256 | 中 | 固定命名、比對結果顯示演算法、測試斷言 |
| 新增演算法時漏改對應位置 | 中 | M1 先消除 `zip` 與切片比對陷阱 |
| 抽出 lib 影響 GUI 行為 | 中 | M4 不混入功能變更，獨立提交 |
| MSI 加入第二個 exe 後影響升級 | 中 | 實測從 v0.3.0 升級與移除 |
| 核取方塊在小視窗放不下 | 低 | 改為兩列並實際檢查 |
| 供應鏈 | 低 | 見下方 |

**RustSec 狀況**（本機資料庫，最後更新 2026-12-16）：

- 測試專案含 `blake3 1.8.9`、`clap 4.6.10` 與其依賴，`cargo audit` 沒有任何通報。
- `keccak` 曾有 RUSTSEC-2026-0012，僅影響 ARMv8 的選用功能，0.1.6 起已修正。專案使用 0.2.2，不受影響。
- 現有 lockfile 沒有漏洞通報，有 7 則停止維護警告，與 `dependencies.md` 記錄一致。
- `glob` 未納入測試專案，但資料庫中沒有它的通報。
- 授權以現有 `deny.toml` 檢查測試專案，結果通過。

### 待你決定

1. **雜湊比對是否一律檢查四種演算法？** 建議是。代價是每 GiB 約多 3 秒。
2. **是否接受 `0x` 開頭的雜湊值？** 以太坊工具常用此格式，目前會判為格式錯誤。建議接受，且只用於雜湊比對，不用於清單。
3. **CLI 檔名？** 建議 `hashsum.exe`。
4. **MSI 是否把 CLI 加入 PATH？** 建議預設不加，或做成可選項目。
5. **CLI 訊息是否只用英文？** 建議是，方便腳本處理。
6. **v0.4.0 與 v0.5.0 是否分開發布？** 建議分開，降低單次變更範圍。
7. **MSRV 是否維持 1.95？** 建議維持。

## 查詢來源

### Context7

| Library ID | 用途 | 版本說明 |
| --- | --- | --- |
| `/websites/rs_sha3_sha3` | `Keccak256` 與 `Sha3_256` | 沒有 0.12.0 的索引，回傳的是 latest。已改以本機 0.12.0 原始碼確認 |
| `/websites/rs_blake3` | `update_rayon`、`update_mmap_rayon`、`update_reader` | latest |
| `/blake3-team/blake3` | SIMD 偵測與 MSVC 建置 | master。SIMD 說明主要來自 C 版文件，Rust 版另以 1.8.9 的 `build.rs` 確認 |
| `/clap-rs/clap` | derive、`ValueEnum`、結束代碼 | main |
| `/websites/rs_b3sum_b3sum` | `b3sum` 的選項與清單格式 | latest |
| `/rust-lang/reference` | let chains 與 match guard | master |

### 其他來源

- crates.io index：各套件的版本、發布日期、MSRV、features
- rust-lang/rust 的 `RELEASES.md`：1.85 至 1.100.1
- BLAKE3 官方 `test_vectors.json`
- 本機 crate 原始碼與 RustSec 資料庫

### 查不到或未驗證

- `tiny-keccak` 在 Context7 沒有收錄，比較依據是 crates.io index，未查閱其 docs.rs 頁面，也未實際編譯。
- `blake3` 沒有宣告 MSRV，上文的 1.85 是由 edition 2024 推得的下限。
- `lexopt` 與 `glob` 只查了 crates.io index，未以 Context7 查詢。
- 映射檔案讀取錯誤的行為屬於 Windows 一般機制，未實際重現。
- 大小與效能來自專案外的小型測試程式，並非在 Hash Tools 中實作後的結果。
- `cmd.exe` 下的 GUI 子系統行為未測試，只測了 PowerShell 7。
