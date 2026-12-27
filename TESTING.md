# Peregrine Falcon 验证指南

在 Windows x64 上从源码根目录执行。开发环境和依赖见 [README](README.md)。测试生成的临时目录、日志和截图可能包含本地路径，发布前请把它们留在打包目录之外。

## Rust 和浏览器扩展

```powershell
cargo fmt --package peregrine-falcon -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets --all-features
node --test
```

Cargo 依赖已缓存时，Clippy 和测试可在 `--locked` 后加 `--offline`。`--all-features` 包含发布工具。扩展测试建议使用 Node.js 22 或更高版本的内置测试运行器，从项目根目录执行 `node --test`，无需安装 npm 包。以下为复测范围和预期行为，不能据此推断测试已通过。

| 扩展测试文件（`browser/tests/`） | 主要检查项 |
| --- | --- |
| `bridge.test.mjs` | 扩展 ID、权限声明、消息限制、右键发送、弹窗选择和接管回执。离线样本 `imsdn-24h2.html` 中的 8 条 BT 与 eD2k 链接应按文件名和精确字节数配成 4 行，仍可选用各自的原始链接。 |
| `capture-persistent.test.mjs` | 已保存规则与权限跨启动保留，大小未知或小文件、延迟安全结论、重定向、软件管家引导器、伪装后缀、文件名回调最长等待 12 秒、接管撤回和跳过原因。 |
| `observer.test.mjs` | 独立的网站权限申请、顶层页面脚本的持久注册与撤销、后台重启、文档标识匹配和响应缓存清理。 |
| `observed.test.mjs` | 将响应信息与页面资源合并，核对类型、完整大小与失败响应，过滤私有链接、媒体分片和受保护的播放器。 |
| `overlay.test.mjs` | 顶层页面的悬浮栏、发送单项和多项、切换协议、刷新后重新核对选择、拖动与收起、导航、协议链接接管和失败后交还浏览器。 |

Node 测试采用模拟的浏览器、页面和本机接口，不安装扩展。单独调试可执行 `node --test browser/tests/overlay.test.mjs` 等命令。只运行 `bridge.test.mjs` 会漏掉其他套件。

Rust 测试使用临时目录、本机回环 HTTP、TCP 和 UDP 服务及 SQLite 事务。单独复测时，把用例名放在命令末尾，例如 `cargo test --locked --all-features --bin peregrine-falcon met_skips_tags_filters_addresses_and_preserves_order`。以下用例不要求从公网取得种子或服务器列表。

| 主题 | 代表用例 |
| --- | --- |
| 默认视图和侧栏顺序 | `startup_shows_finished_tasks_and_keeps_trash_out_of_select_all`、`primary_tabs_follow_sidebar_order_without_file_categories` |
| 三个视图的删除按钮 | `unfinished_rows_keep_the_same_controls_in_all_and_downloading`、`finished_rows_keep_the_same_controls_in_all_and_finished`、`trash_has_one_delete_and_categories_keep_their_controls` |
| 首次关闭选择 | `fresh_and_legacy_profiles_default_to_tray_without_silently_choosing`、`first_close_both_choices_survive_database_round_trip`、`close_choice_commits_only_the_window_preference_before_ack` |
| 新建下载列表 | `one_checklist_preserves_deselected_rows_and_exact_receipts`、`filenames_and_query_params_cannot_collapse_distinct_downloads`、`clipboard_and_browser_can_share_a_row_without_owning_each_other` |
| 多次请求的入队回执 | `incoming_batch_groups_receipts_and_waits_for_a_committed_mixed_snapshot`、`incoming_batch_skips_revoked_and_edited_claims_without_losing_their_peers`、`incoming_batch_partially_succeeds_only_for_acknowledged_live_sources`、`incoming_batch_rejects_every_receipt_on_failed_commit_or_preflight` |
| 暂停、重启、并发与恢复 | `ordinary_add_preserves_pause_flags_and_counts_only_acknowledged_ids`、`pause_resume_and_archive_target_only_the_selected_live_downloads`、`real_http_restores_paused_tasks_and_resumes_in_fifo_order`、`real_http_full_site_waits_in_order_while_an_independent_site_finishes` |
| 剪贴板识别与监听 | `ordinary_web_pages_require_opt_in`、`filters_credentials_before_prompting_even_inside_wrappers_or_trackers`、`consumes_only_the_latest_new_sequence_once`、`requires_a_known_external_owner_and_honors_privacy_formats`。后两项使用 Windows 模块。 |
| eD2k 格式、找源与大文件 | `windows_iso_keeps_64_bit_length_and_hash_order`、`met_skips_tags_filters_addresses_and_preserves_order`、`real_tcp_login_and_packed_reply_match_only_the_requested_file`、`full_part_crosses_4_gib_and_next_part_reuses_the_slot` |
| eD2k 限速、校验和断点 | `ed2k_respects_pause_capacity_rate_changes_and_proxy_policy`、`drops_corrupt_source_and_retries_the_same_part_on_another_peer`、`parallel_sources_pause_with_verified_tail_and_resume_only_missing_part` |
| BT 磁力与 DHT | `cached_route_finds_a_peer_from_one_reply_while_bootstrap_is_silent`、`stale_hint_cannot_delay_live_bootstrap_and_only_verified_contacts_are_exported`、`loopback_magnet_metadata_piece_verification_and_no_seeding` |
| 大小提示与错误详情 | `size_hint_is_limited_to_one_unambiguous_link`、`preflight_shortfall_is_visible_and_the_exact_sizes_survive_in_details`、`diagnostic_context_hides_local_paths_and_signed_addresses` |
| 磁盘预检与重试 | `disk_space_check_preserves_the_http_partial_and_checkpoint`、`disk_space_check_for_byte_range_playlist_precedes_any_output_reset`、`disk_space_for_a_magnet_uses_the_verified_selection_instead_of_xl`、`disk_space_failure_keeps_the_selected_torrent_and_retries_the_same_job` |
| 更新策略 | `no_background_checks_downloads_or_installation_without_opt_in`、`an_interruption_requires_a_fresh_minute_in_the_background` |

其他回归包括 HTTP 断流重试、重定向和代理、分段校验、HLS 顺序写入、分时限速、跨协议共享并发、站点规则、暂停与重启后恢复下载队列、SHA-256 比对、入队回执、签名清单及增量还原。模拟服务器和对等端只能证明相应的本机路径，公网服务器可用性、实际找源率和公网吞吐量需另行记录。

## 实际窗口回归

使用 PowerShell 7、Python 3.11 或更高版本和 Pillow，保证桌面能容纳 1080 × 700 逻辑像素的窗口。测试读取窗口的 DPI。以下脚本启动真实桌面程序，将 `PEREGRINE_HOME` 指向各自的临时配置，并将消息发给自己的测试窗口。运行时避免手动操作这些窗口。托盘测试需要带有 Windows 资源管理器和通知区的桌面，不能只在不含桌面外壳的隔离环境中运行。

在单独的 PowerShell 会话中构建诊断版。`PEREGRINE_SOUND_TRACE` 让诊断版只记录音效事件。`PEREGRINE_NO_CLIPBOARD` 禁止常规窗口测试监听系统剪贴板。常规套件在临时配置中设为关闭即退出，`first_close.py` 单独验证未保存关闭偏好时的行为。`qa/qa_desktop.py` 会为每个命令创建独立的非显示桌面，先核对测试进程及其子进程所在的桌面。该方式不隔离剪贴板，专用剪贴板测试见下文。

```powershell
cargo build --locked --release --bin peregrine-falcon --features frame-trace
if ($LASTEXITCODE -ne 0) { throw 'Build failed' }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { '.\target' }
$exe = (Resolve-Path (Join-Path $target 'release\peregrine-falcon.exe')).Path
$env:PEREGRINE_SOUND_TRACE = '1'
$env:PEREGRINE_NO_CLIPBOARD = '1'
$suites = @(
    'desktop_smoke', 'desktop_edges', 'all_tasks', 'list_scroll',
    'first_close', 'close_race', 'minimized_links', 'multiple_incoming',
    'settings_pages', 'preferences_ui', 'advanced_ui',
    'inspect_ui', 'native_pickers',
    'material_ui', 'transfer_sounds',
    'integrated_ui', 'browser_bridge_v2'
)
foreach ($suite in $suites) {
    python -B -X utf8 qa/qa_desktop.py python -B -X utf8 -u "qa/$suite.py" $exe
    if ($LASTEXITCODE -ne 0) { throw "Failed $suite" }
}
```

| 脚本 | 应核对的行为 |
| --- | --- |
| `desktop_smoke` | 添加一批下载、暂停、重启、只请求剩余区间、逐字节校验，以及搜索、详情、移除与恢复。 |
| `desktop_edges` | 无效地址和设置不会覆盖已保存数据。暂停入队、筛选、排序、紧凑模式、取消删除和清空回收站。 |
| `all_tasks` | 默认显示全部任务。核对全部任务、下载中、已完成三个视图的行内删除，含紧凑模式、筛选、另选其他行、取消、删除进行中任务、回收站还原和保留已完成文件。 |
| `list_scroll` | 两种行高均可滚动并回到原记录。860 × 560 窗口仍能进入设置和返回列表。 |
| `first_close` | 使用未预设关闭偏好的两个临时配置。核对首次关闭、重复关闭、标题栏 ×、Alt+F4 对应的系统关闭命令、Esc 不保存、默认收至托盘、还原未提交草稿、选择退出后重启仍直接退出，以及从下载设置切换偏好。 |
| `minimized_links` | 最小化后，浏览器接管请求应恢复原窗口。已有手动草稿不丢失，结束当前操作后再显示新链接。诊断版还用固定的模拟剪贴板消息检查普通文字不唤起、下载链接只弹一次，取消前后均无入队、文件或代理连接。 |
| `multiple_incoming` | 连续收到 A、B、A，合并为两行。按 ↓ 和空格取消勾选 B，关闭「添加后立即下载」再提交。两个 A 回执均应接受，B 应撤回，SQLite 与引擎队列中只有一个暂停的 A。另测默认全选、单独撤回一条重复请求、一次 Esc 取消余下项且无代理连接。 |
| `close_race` | 保存设置、添加暂停任务或确认移除后立刻关闭，重启后核对持久化结果。 |
| `settings_pages` | 逐一切换九个栏目，对比设置窗口以外的背景，并检查正文确实切换。 |
| `preferences_ui` | 编辑代理、超时、重试、文件分类与跨午夜限速，核对连接记录、无效清单地址拦截、四种更新模式切换、手动模式下的两个地址保存和重启，确认重名预检在联网前拒绝提交。 |
| `advanced_ui` | 在真实任务详情中比对正确与错误的 SHA-256，核对站点只保存主机、取消移除保留规则，重启后站点规则和已完成任务仍在且不发起新请求。 |
| `inspect_ui` | 在本机无外发代理上验证手动触发单字节探测、采用文件名、只检查所选 HLS 子清单、不抓取媒体分片和取消后保留草稿。 |
| `native_pickers` | 打开并取消 Windows 原生种子选择、任务目录、默认目录和更新清单对话框，确认设置、任务和目录内容未改变。 |
| `material_ui` | 透明度拖动、键盘微调、预览、取消、恢复默认、重启持久化及跨页保存。 |
| `transfer_sounds` | 同时开始多个任务应静音，完成合并提示，失败独立提示，重启和静音模式无额外声效。这里只检查应用请求的提示音事件。 |
| `magnet_files` | 以缓存的本地样本测试 860×560 窗口、填充分片隐藏、磁力预选、取消和二次修改、混合来源确认及重启后只保留选中文件。无需公网。 |
| `integrated_ui` | 用本机消息帧打开任务确认窗口，检查动态分段和本地多文件种子选择。 |
| `browser_bridge_v2` | 无窗口握手与来源校验、独立撤回、已有任务打开详情、重名拦截、单行 F2 编辑和修改链接后解除接管、数据库写锁期间延后成功回执、确认后立即关窗。 |
| `tray_smoke` / `tray_controls` | 最小化后继续传输、托盘图标、二次启动恢复、关闭偏好、右键退出和图标清理。 |

在带 Windows 资源管理器和通知区的交互式测试桌面上单独运行托盘套件，不经 `qa_desktop.py`。

```powershell
foreach ($suite in 'tray_smoke', 'tray_controls') {
    python -B -X utf8 "qa/$suite.py" $exe
    if ($LASTEXITCODE -ne 0) { throw "Failed $suite" }
}
```

本机消息测试直接调用程序的标准输入输出协议，不要求注册真实浏览器。实际扩展加载还需单独验证。诊断版和普通版共用 Cargo 输出路径，发布前重新构建普通版，避免把诊断版交给 `-SkipBuild`。

在主列表测试 **Ctrl+1** 至 **Ctrl+4**，依次核对全部任务、下载中、已完成、回收站，确认搜索框编辑时不切换视图。前三个视图的行内删除均先确认再移至回收站。回收站有独立的永久删除确认。分别确认删除记录和清空回收站都保留已完成文件。

### 不使用真实剪贴板的链接测试

上面的 `first_close.py`、`all_tasks.py`、`multiple_incoming.py` 和 `minimized_links.py` 都只需要一个位置参数，即程序的完整路径。`multiple_incoming.py` 与 `minimized_links.py` 会核对私有桌面名称，须经 `qa/qa_desktop.py` 启动。两者直接使用本机消息协议和不向外转发的回环代理，不要求注册或启动浏览器。

`minimized_links.py` 的完整测试需要 `frame-trace`。它在子进程中设置 `PEREGRINE_NO_CLIPBOARD=1` 和 `PEREGRINE_QA_CLIPBOARD_EVENTS=1`，仅向测试窗口发送固定样本消息，不读取也不改写真实剪贴板。用普通发布版时，改为下列命令并加 `--browser-only`，只验证浏览器请求和原草稿的恢复。请根据实际解压目录设置 `$releaseExe`。

```powershell
$releaseExe = (Resolve-Path '.\dist\PeregrineFalcon\Peregrine Falcon.exe').Path
python -B -X utf8 qa/qa_desktop.py python -B -X utf8 -u qa/minimized_links.py $releaseExe --browser-only
if ($LASTEXITCODE -ne 0) { throw "Browser wake-up regression failed" }
```

补充检查时，在新建下载列表用 **↑ / ↓** 移动，**空格** 切换一行，**Ctrl+A** 全选，再点表头 **全选** 清空。取消勾选某行后重复发送其地址，核对仍未勾选。只有一行时按 **F2** 编辑，核对实际修改地址后才解除原下载的接管。重新发送与现有任务相同的链接，核对只有重复项时打开详情，有新项时只追加新项。

### 独立窗口站中的真实复制测试

此项与模拟消息分开记录。`qa/clipboard_isolated.py` 自行创建独立的非交互窗口站及桌面，只在该窗口站内执行 Win32 剪贴板操作。子进程会清除继承的 `PEREGRINE_NO_CLIPBOARD`，使用临时配置验证 Windows 默认行为。请传入本地磁盘上启用了 `frame-trace` 的诊断版。预检只检查隔离环境，不读取剪贴板，也不启动桌面程序。

```powershell
python -B -X utf8 qa/clipboard_isolated.py --check-isolation
if ($LASTEXITCODE -ne 0) { throw "Clipboard isolation unavailable" }
python -B -X utf8 qa/clipboard_isolated.py $exe
if ($LASTEXITCODE -eq 2) { throw "Private station or GPUI unavailable" }
if ($LASTEXITCODE -ne 0) { throw "Clipboard regression failed" }
```

预期启动前已有内容、普通网页、混合文字、含敏感参数或带隐私标记的文本都不弹窗。外部程序新复制的有效下载链接应只打开一次确认窗口，未提交前数据库和下载目录中都应没有新任务。退出码 2 表示环境不可用，不能记为通过。请在支持私有窗口站的隔离 Windows 虚拟机中复测，勿改用日常桌面的剪贴板。

## 本机下载基准

```powershell
python -B -X utf8 qa/qa_desktop.py python -B -X utf8 -u qa/download_benchmark.py $exe
```

脚本只运行 Peregrine Falcon 和本机回环服务。数据量 32 MiB，每条连接上限 8 MiB/s。支持 Range 时交替测试 1 个和 8 个连接槽各三次，另测一次服务器忽略 Range 时的行为。计时从收到首次 GET 到最终文件出现，排除应用启动、界面操作、摘要验证及数据库确认耗时。脚本核对文件长度、SHA-256、并发请求峰值和无 Range 时的 GET 次数。记录中位数时保留这些条件，结果仅说明该环境下的分段调度表现。

磁力吞吐量用例默认忽略，需单独运行。它使用一个已知的本机对等端和 16 MiB 固定数据，分别记录元数据获取和包含准备及校验的分片传输耗时。此用例关闭 DHT，不能衡量公网找源速度。

```powershell
cargo test --locked --release --bin peregrine-falcon loopback_magnet_throughput -- --ignored --nocapture
```

## 画面和帧时间

`desktop_smoke.py` 会输出本次测试目录，`gui-test.ps1` 把截图放在该目录的上一级。用实际输出路径替换下面的文件名。圆角检查分别拟合四个角，允许最多两个物理像素的轮廓误差。

```powershell
python -B -X utf8 qa/sheet_corners.py desktop-add.png desktop-settings.png desktop-details.png desktop-confirm.png
```

在交互式测试桌面继续使用上述诊断版，保持测试窗口位于前台，为三种材质强度各生成一个 CSV。只测界面时可加 `--ui-only` 跳过本机下载。

```powershell
foreach ($value in 0, 50, 100) {
    $csv = Join-Path $env:TEMP ("falcon-$value-" + [guid]::NewGuid() + '.csv')
    python -B -X utf8 qa/frame_qa.py $exe $csv --transparency $value
    if ($LASTEXITCODE -ne 0) { throw "Frame check failed at $value" }
    Write-Output $csv
}
python -B -X utf8 qa/frame_qa.py --analyze $csv
```

记录包含界面渲染时间戳、窗口前台状态、动画请求、当前栏目和显示器标称刷新率。百分位数统计动画期间相邻渲染回调的间隔。输入和引擎事件也会触发渲染，因此这些数值不能直接换算成显示器实际呈现的帧数。

## 发布前联调

Peregrine Falcon **1.0 正式版** 使用语义版本号 `1.0.0`。发布前请核对 `Cargo.toml` 的软件包版本、桌面程序版本、分发文件名和已验签的更新清单。后续更新应使用更高版本号。

### 真实 Chrome 和 Edge 自测

在专用 Windows 测试账户和浏览器配置中，按[安装说明](browser/README.md)分别测试 Chrome 和 Edge。浏览器本机注册作用于当前 Windows 用户，单独设置 `PEREGRINE_HOME` 不能隔离注册表。

1. 在 Edge 和 Chrome 106 及以上版本分别注册、加载并检查扩展 ID、版本与桌面握手。首次使用两项可选开关均应关闭，手动发送和一次性查找应可用，不要求下载管理或长期网站访问权限。
2. 单开 **自动接管下载**，分别测试拒绝和授予 `downloads`。授权后关闭弹窗再重启浏览器，无须重复授权即可接管符合规则的安全 HTTPS 下载。核对默认 0 MiB、正门槛、未知大小、例外域名、查询参数、跨源跳转、管家引导器与伪装安装包。核对近期 **上次未接管** 原因中无网址或文件名。
3. 用受控的慢速文件检查确认入队前浏览器继续传输。连续点击多个链接，核对所有请求进入一个 **新建下载** 列表，重复请求只增加行内合并计数。提交勾选的项目后，未勾选的下载仍由浏览器处理。另用小文件核对 `onDeterminingFilename` 不改文件名，等待保存最多 12 秒，取消或出错提前放行。拒绝、编辑草稿链接、主机断开、超时、规则修改、权限撤销时，扩展不应取消原下载。只有成功入队后才可取消仍匹配且进行中的原任务。浏览器先完成应保留文件。另测入队后桌面下载失败，确认不会自动重启已取消的浏览器任务。
4. 单开 **网页资源悬浮栏**，核对 `webRequest`、`http://*/*` 和 `https://*/*` 的独立授权及撤销。使用可控的公开资源页核对自动显示、无资源时隐藏、拖动、收起、按页隐藏、延迟播放、筛选、多选、切换 BT/eD2k、发送单项和多项。扫描时桌面端不应出现下载草稿，切换页面后不得发送上一页的结果。
5. 两项都开时，核对用户直接左键点击已识别的磁力、eD2k 或迅雷链接，模拟点击及未识别链接不应被截获。发送失败时检查 **交还浏览器** 和 **忽略本次接管**。若桌面已收到协议链接，再取消确认应无新增任务。
6. 分别撤销两项授权，再确定右键和弹窗手动发送仍可用。移除测试扩展和本机注册，检查 Edge 是否仍沿用 Chrome 注册。

### 两个真实版本的隔离升级

脚本需要 Python 的 `cryptography` 和 Pillow。准备一份支持更新页的旧版完整程序目录，以及[发布工具](docs/RELEASING.md)用同一公钥、以该目录为基准生成的较新版本。将下列路径改为实际位置。发布目录必须有有效的签名清单、对应的 `.pfd` 和 `.pff` 文件，以及唯一一份匹配的 `*-windows-x64.zip`。没有增量包的发布目录无法运行这组完整测试。为保持离线，使用未预置外部镜像且清单中没有 `full_url` 的本地测试发布目录。

```powershell
$env:PEREGRINE_QA_FEED = (Resolve-Path '.\dist\candidate').Path
$old = (Resolve-Path '.\previous\PeregrineFalcon\Peregrine Falcon.exe').Path
python -B -X utf8 qa/qa_desktop.py python -B -X utf8 -u qa/release_update.py $old
if ($LASTEXITCODE -ne 0) { throw "Release update regression failed" }
```

`release_update.py` 会为每个用例复制旧版目录、创建临时配置，在本机启动临时 HTTPS 服务，并只向被测进程传入测试证书路径。不会写入系统证书库。默认覆盖八种情况。可以用环境变量 `PEREGRINE_QA_CASES` 指定以英文逗号分隔的用例名。

| 用例 | 预期 |
| --- | --- |
| `incremental`、`local` | 线上模拟路径只取清单和匹配补丁。本地路径通过真实文件选择器读清单，不请求测试服务。两者都应重启新版。 |
| `fallback`、`different-base` | 补丁损坏时转用完整包。原目录与基准不同时直接获取完整包。 |
| `bad-signature`、`both-fail` | 错误签名或两种包都损坏时，旧版保持原样，不留下可安装的更新。 |
| `cancel`、`active-block` | 可放弃已校验的更新。正在下载时不允许重启安装。 |

成功路径会核对健康确认和暂存清理、逐文件比对目标 ZIP、检查用户额外文件与偏好保留。增量路径还会验证暂停任务保留。该脚本可用本地成品运行，无需持有发布私钥。

### 更新策略与空闲安装

另用已包含四种更新策略的旧版和以它为基准的较高版本测试更新策略。沿用上面的 `$old` 和 `PEREGRINE_QA_FEED`。`qa/update_policy.py` 只接受 `qa/qa_desktop.py` 创建的非显示测试桌面，要求有增量包及完整包，且签名清单中没有外部 `full_url`。

```powershell
$env:PEREGRINE_QA_IDLE = '1'
python -B -X utf8 qa/qa_desktop.py python -B -X utf8 -u qa/update_policy.py $old
if ($LASTEXITCODE -ne 0) { throw "Update policy regression failed" }
```

核对 `default`、`disabled` 不检查，`legacy`、`check` 只取清单，`mirror` 读取指定完整包，`mirror-corrupt` 在镜像损坏时回退。`active`、`modal`、`download` 要跨过完整的空闲时段仍不重启。只有设置 `PEREGRINE_QA_IDLE=1` 才会附加 `idle` 用例，实际验证后台连续空闲 60 秒后的安装、重启及文件一致性。

### 实际发行渠道与补充检查

如需验证正式渠道，在独立配置中使用发布者预置或提供的 HTTPS 清单地址，检查签名、下载路径、重定向和缓存刷新。核对全新配置默认手动更新，启动时不检查。按所选策略分别核对提示、自动下载及重启条件。另在临时副本中核对过期或同版本清单拒绝替换、新版启动失败回滚、手动加载的扩展重新加载。移动或复制测试程序时保留原文件名及配套目录。

上述步骤是复测方法。写测试报告时请分别列出实测环境、运行的命令、结果和未覆盖的场景，区分模拟 API、真实窗口和正式线上渠道。

### BT 和 eD2k 网络诊断

默认测试套件只连接回环端点。公网用例由单独的环境变量和忽略标记隔离，请只对已获授权的链接单独运行。公开查询会向相应节点披露 IP 和资源哈希。

- `authorized_information_only_magnet` 与 `authorized_information_only_ed2k` 分别读取磁力元数据和服务器来源计数。后者不连接文件来源。
- `authorized_magnet_disk_sample` 使用独立临时目录，禁用文件上传、入站监听、局域网发现和自动端口映射。预览模式检查文件列表与任务交接。下载阶段限速 1 MiB/s，预览模式最多 17 秒，普通模式最多 62 秒。它按分片复读校验并删除临时样本，不代表不限速吞吐量。
- `authorized_one_ed2k_part` 只在明确启用后连接来源并在内存中校验至多一个完整电驴分块。服务器给出地址不能证明该来源可上传。
