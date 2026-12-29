# Paperwing 验证指南

在 Windows x64 上从源码根目录执行。准备 Rust 的 MSVC 工具链、Windows SDK、Visual C++ 构建工具及 Cargo 的 rustfmt 和 Clippy 组件。Rust 依赖见 [Cargo.toml](Cargo.toml) 和 [Cargo.lock](Cargo.lock)。测试生成的临时目录、日志和截图可能包含本地路径，发布前请把它们留在打包目录之外。

## Rust 和浏览器扩展

```powershell
cargo fmt --package paperwing -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets --all-features
node --test
```

Cargo 依赖已缓存时，Clippy 和测试可在 `--locked` 后加 `--offline`。`--all-features` 包含发布工具。扩展测试建议使用 Node.js 22 或更高版本的内置测试运行器，从项目根目录执行 `node --test`，无需安装 npm 包。以下为复测范围和预期行为，不能据此推断测试已通过。

| 扩展测试文件（`browser/tests/`） | 主要检查项 |
| --- | --- |
| `bridge.test.mjs` | 扩展 ID、权限声明、消息限制、右键发送、弹窗选择和接管回执。离线样本 `imsdn-24h2.html` 中的 8 条 BT 与 eD2k 链接应按文件名和精确字节数配成 4 行，仍可选用各自的原始链接。 |
| `capture-persistent.test.mjs` | 已保存规则与权限跨启动保留，大小未知或小文件、延迟安全结论、重定向、软件管家引导器、伪装后缀、文件名回调最长等待 12 秒、接管撤回和跳过原因，以及 `.mpd` 与 `.7z.001`、`.zip.002` 等后缀。 |
| `capture-history.test.mjs` | 本次会话近 15 分钟最多 12 条匿名记录，检查同一草稿重复发送、过期清理、隐私字段过滤、按回执只读查询及无效回复。 |
| `capture-popup.test.mjs` | 区分手动发送与接管状态。有效的已知总大小才画进度环，核对零进度、未知大小、旧版桌面端、过期回复和弹窗隐藏后停止查询。 |
| `resource-page.test.mjs` | 150 条链接先筛选后分页、跨页保留、大小未知、视频来源分组、HLS 与 DASH 直链、分卷缺号、扫描上限和筛选后只选择命中项。 |
| `observer.test.mjs` | 独立的网站权限申请、顶层页面脚本的持久注册与撤销、后台重启、文档标识匹配和响应缓存清理。 |
| `observed.test.mjs` | 将响应信息与页面资源合并，核对类型、完整大小与失败响应，过滤私有链接、媒体分片和受保护的播放器。 |
| `overlay.test.mjs` | 顶层页面的悬浮栏、发送单项和多项、切换协议、刷新后重新核对选择、跨页勾选、切换视频来源、缺卷提示、超限拦截、拖动与收起、导航、协议链接接管和失败后交还浏览器。 |

Node 测试采用模拟的浏览器、页面和本机接口，不安装扩展。单独调试可执行 `node --test browser/tests/overlay.test.mjs` 等命令。只运行 `bridge.test.mjs` 会漏掉其他套件。

Rust 测试使用临时目录、本机回环 HTTP、TCP 和 UDP 服务及 SQLite 事务。单独复测时，把用例名放在命令末尾，例如 `cargo test --locked --all-features --bin paperwing met_skips_tags_filters_addresses_and_preserves_order`。以下用例不要求从公网取得种子或服务器列表。

| 主题 | 代表用例 |
| --- | --- |
| 默认视图和侧栏顺序 | `startup_shows_finished_tasks_and_keeps_trash_out_of_select_all`、`primary_tabs_follow_sidebar_order_without_file_categories` |
| 侧栏计数和跨栏搜索 | `sidebar_counts_intersect_search_with_each_tab_independently`、`category_section_depends_on_non_trashed_tasks_even_when_search_hides_them`、`search_intersects_category_without_exposing_trashed_files` |
| 三个视图的删除按钮 | `unfinished_rows_keep_the_same_controls_in_all_and_downloading`、`finished_rows_keep_the_same_controls_in_all_and_finished`、`trash_has_one_delete_and_categories_keep_their_controls` |
| 回收站删除与只删记录 | `purge_after_restart_deletes_only_selected_outputs_and_is_idempotent`、`replacement_blocks_whole_batch_then_records_only_keeps_every_file`、`stale_confirmations_cannot_erase_a_restored_or_live_task` |
| 旧记录、文件替换和占用 | `legacy_rows_never_acquire_identity_by_name_even_after_restore`、`refuses_replacement_with_equal_times_and_size`、`busy_output_is_retryable_without_restarting_the_session` |
| BT 永久删除范围 | `unselected_and_user_added_files_are_outside_the_manifest`、`old_and_new_selections_survive_restart_and_preflight_together`、`pause_or_recycle_cannot_refresh_an_edited_files_stamp` |
| 玻璃和折纸 | `every_percent_removes_blur_until_clear_glass`、`tap_completes_the_fold_glides_and_unfolds_into_the_pocket`、`custom_curve_visits_its_knots_even_with_a_reversal`、`recall_does_not_jump_restart_the_beat_or_accept_stale_frames` |
| 首次关闭选择 | `fresh_and_legacy_profiles_default_to_tray_without_silently_choosing`、`first_close_both_choices_survive_database_round_trip`、`close_choice_commits_only_the_window_preference_before_ack` |
| 新建下载列表 | `one_checklist_preserves_deselected_rows_and_exact_receipts`、`filenames_and_query_params_cannot_collapse_distinct_downloads`、`clipboard_and_browser_can_share_a_row_without_owning_each_other` |
| 多次请求的入队回执 | `incoming_batch_groups_receipts_and_waits_for_a_committed_mixed_snapshot`、`incoming_batch_skips_revoked_and_edited_claims_without_losing_their_peers`、`incoming_batch_partially_succeeds_only_for_acknowledged_live_sources`、`incoming_batch_rejects_every_receipt_on_failed_commit_or_preflight` |
| 暂停、重启、并发与恢复 | `ordinary_add_preserves_pause_flags_and_counts_only_acknowledged_ids`、`pause_resume_and_archive_target_only_the_selected_live_downloads`、`real_http_restores_paused_tasks_and_resumes_in_fifo_order`、`real_http_full_site_waits_in_order_while_an_independent_site_finishes` |
| HTTP 单任务连接上限与限速 | `running_http_limit_raises_then_drains_without_reprobing_or_restarting`、`http_limit_matches_new_site_and_global_caps_without_forgetting_the_choice`、`site_and_global_budget_are_charged_together_without_additive_delay` |
| HTTP 分段停滞和站点冷却 | `three_active_peers_do_not_mask_a_stalled_lane_or_get_restarted`、`bounded_lane_retries_do_not_multiply_into_new_probes_and_healthy_lane_drains`、`retry_after_on_one_range_pauses_new_same_origin_requests_only` |
| HTTP 换源与断点保护 | `rebind_requires_same_effective_url_strong_tag_and_intact_local_bytes`、`checkpoint_guard_original_link_rechecks_expiry_and_requires_explicit_consent`、`offer_requires_a_single_public_match_and_a_stopped_http_task` |
| 接管进度和旧回执隔离 | `progress_does_not_cross_desktop_sessions_or_rebind_a_reused_id`、`progress_must_postdate_admission_even_if_the_older_snapshot_is_recent` |
| 剪贴板识别与监听 | `ordinary_web_pages_require_opt_in`、`filters_credentials_before_prompting_even_inside_wrappers_or_trackers`、`consumes_only_the_latest_new_sequence_once`、`requires_a_known_external_owner_and_honors_privacy_formats`。后两项使用 Windows 模块。 |
| eD2k 格式、找源与大文件 | `windows_iso_keeps_64_bit_length_and_hash_order`、`met_skips_tags_filters_addresses_and_preserves_order`、`real_tcp_login_and_packed_reply_match_only_the_requested_file`、`full_part_crosses_4_gib_and_next_part_reuses_the_slot` |
| eD2k 限速、校验和断点 | `ed2k_respects_pause_capacity_rate_changes_and_proxy_policy`、`drops_corrupt_source_and_retries_the_same_part_on_another_peer`、`parallel_sources_pause_with_verified_tail_and_resume_only_missing_part` |
| eD2k 排队、退避与询问其他来源 | `queue_maintenance_per_peer_backoff_cannot_multiply_the_job_request_limit`、`queue_maintenance_reports_only_real_ranks_and_stops_on_pause`、`packed_answer_adds_one_peer_while_queued_without_recursive_queries` |
| 可选 Kad 引导与回环查源 | `missing_or_empty_directory_is_distinct_from_a_corrupt_directory`、`optional_kad_does_not_delay_the_server_while_looking_up_the_same_file`、`optional_kad_stops_on_pause_even_when_a_server_has_already_failed` |
| BT 重选和文件保护 | `active_reselection_stops_the_old_handle_and_rechecks_only_requested_files`、`expanding_after_completion_requests_only_the_missing_piece_from_a_loopback_peer`、`reopened_selection_refuses_an_unrelated_file_even_at_the_same_length` |
| HLS 与静态 DASH 选项 | `dash_vod_and_hls_selected_renditions_include_the_default_audio_track`、`media_queue_keeps_selection_across_restart_and_publishes_only_complete_tracks`、`rejects_live_protected_external_or_unbounded_manifests` |
| 双轨 fMP4 封装与恢复 | `paired_hls_pause_restores_both_track_clocks_and_checks_map_integrity`、`dash_vod_failed_audio_recovers_without_replaying_video`、`restores_each_track_clock_and_refuses_gaps_replays_and_unpaired_tails` |
| BT 磁力与 DHT | `cached_route_finds_a_peer_from_one_reply_while_bootstrap_is_silent`、`stale_hint_cannot_delay_live_bootstrap_and_only_verified_contacts_are_exported`、`loopback_magnet_metadata_piece_verification_and_no_seeding` |
| 大小提示与错误详情 | `size_hint_is_limited_to_one_unambiguous_link`、`preflight_shortfall_is_visible_and_the_exact_sizes_survive_in_details`、`diagnostic_context_hides_local_paths_and_signed_addresses` |
| 磁盘预检与重试 | `disk_space_check_preserves_the_http_partial_and_checkpoint`、`disk_space_check_for_byte_range_playlist_precedes_any_output_reset`、`disk_space_for_a_magnet_uses_the_verified_selection_instead_of_xl`、`disk_space_failure_keeps_the_selected_torrent_and_retries_the_same_job` |
| 更新策略 | `no_background_checks_downloads_or_installation_without_opt_in`、`an_interruption_requires_a_fresh_minute_in_the_background` |
| 更新清单和便携包身份 | `reject_wrong_identity_invalid_digest_lengths_and_conflicting_artifacts`、`paperwing_rejects_mixed_bundles_and_incomplete_or_foreign_extensions` |

其他回归包括 HTTP 断流重试、重定向和代理、分段校验、HLS 顺序写入、分时限速、跨协议共享并发、站点规则、暂停与重启后恢复下载队列、SHA-256 比对、入队回执、签名清单及增量还原。模拟服务器和对等端只能证明相应的本机路径，公网服务器可用性、实际找源率和公网吞吐量需另行记录。

## 实际窗口回归

使用 PowerShell 7、Python 3.11 或更高版本和 Pillow，保证桌面能容纳 1080 × 700 逻辑像素的窗口。测试读取窗口的 DPI。以下脚本启动真实桌面程序，将 `PEREGRINE_HOME` 指向各自的临时配置，并将消息发给自己的测试窗口。运行时避免手动操作这些窗口。托盘测试需要带有 Windows 资源管理器和通知区的桌面，不能只在不含桌面外壳的隔离环境中运行。

在单独的 PowerShell 会话中构建诊断版。`PEREGRINE_SOUND_TRACE` 让诊断版只记录音效事件。`PEREGRINE_NO_CLIPBOARD` 禁止常规窗口测试监听系统剪贴板。常规套件在临时配置中设为关闭即退出，`first_close.py` 单独验证未保存关闭偏好时的行为。`qa/qa_desktop.py` 会为每个命令创建独立的非显示桌面，先核对测试进程及其子进程所在的桌面。该方式不隔离剪贴板，专用剪贴板测试见下文。

```powershell
cargo build --locked --release --bin paperwing --features frame-trace
if ($LASTEXITCODE -ne 0) { throw 'Build failed' }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { '.\target' }
$exe = (Resolve-Path (Join-Path $target 'release\paperwing.exe')).Path
$env:PEREGRINE_SOUND_TRACE = '1'
$env:PEREGRINE_NO_CLIPBOARD = '1'
$suites = @(
    'desktop_smoke', 'desktop_edges', 'all_tasks', 'purge_files', 'empty_sections', 'list_scroll',
    'first_close', 'close_race', 'minimized_links', 'multiple_incoming',
    'settings_pages', 'preferences_ui', 'advanced_ui', 'kad_options',
    'http_limit', 'source_refresh', 'inspect_ui', 'media_picker',
    'magnet_files', 'bt_reselect', 'native_pickers',
    'material_ui', 'nav_proximity', 'sidebar_behavior', 'paper_ui', 'window_restore', 'transfer_sounds',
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
| `all_tasks` | 默认显示全部任务。核对全部任务、下载中、已完成三个视图的行内删除，含紧凑模式、筛选、另选其他行、取消、移除进行中任务、回收站还原和移入时保留已完成文件。 |
| `purge_files` | 在独立目录用回环服务生成五个完成任务和两个失败任务。核对移入、还原、重启、永久删除默认勾选、取消勾选只删记录、占用后重试、同名替换和内容修改。清空回收站预检失败时其他文件应保留，失败任务的预定路径不应误删后来放入的文件。 |
| `empty_sections` | 在空队列中切换全部任务、下载中、已完成和回收站，对比四幅不同的提示插图。核对左上角的纸鸟图标，内容区不再重复栏目标题。 |
| `nav_proximity` | 在默认与最小窗口下核对指针靠近时侧栏渐变、移开恢复、选中项不变、底栏圆角及设置打开后的背景。 |
| `sidebar_behavior` | 用 16 个本机任务核对默认与最小窗口都能同时显示六个分类。检查各栏匹配数、跨栏保留搜索、重复点击保留勾选和滚动位置、快速切换、移入回收站及还原后的计数。 |
| `list_scroll` | 两种行高均可滚动并回到原记录。860 × 560 窗口仍能进入设置和返回列表。 |
| `first_close` | 使用未预设关闭偏好的两个临时配置。核对首次关闭、重复关闭、标题栏 ×、Alt+F4 对应的系统关闭命令、Esc 不保存、默认收至托盘、还原未提交草稿、选择退出后重启仍直接退出，以及从下载设置切换偏好。 |
| `minimized_links` | 最小化后，浏览器接管请求应恢复原窗口。已有手动草稿不丢失，结束当前操作后再显示新链接。诊断版还用固定的模拟剪贴板消息检查普通文字不唤起、下载链接只弹一次，取消前后均无入队、文件或代理连接。 |
| `multiple_incoming` | 连续收到 A、B、A，合并为两行。按 ↓ 和空格取消勾选 B，关闭「添加后立即下载」再提交。两个 A 回执均应接受，B 应撤回，SQLite 与引擎队列中只有一个暂停的 A。另测默认全选、单独撤回一条重复请求、一次 Esc 取消余下项且无代理连接。 |
| `close_race` | 保存设置、添加暂停任务或确认移除后立刻关闭，重启后核对持久化结果。 |
| `settings_pages` | 逐一切换九个栏目，对比设置窗口以外的背景，并检查正文确实切换。 |
| `preferences_ui` | 编辑代理、超时、重试、文件分类与跨午夜限速，核对连接记录、无效清单地址拦截、四种更新模式切换、手动模式下的两个地址保存和重启，确认重名预检在联网前拒绝提交。 |
| `advanced_ui` | 在真实任务详情中比对正确与错误的 SHA-256，核对站点只保存主机、取消移除保留规则，重启后站点规则和已完成任务仍在且不发起新请求。 |
| `kad_options` | 检查 **为电驴任务启用 Kad 找源** 默认关闭，与公共 Tracker 开关互不影响。核对取消、保存、重启、关闭及底部按钮无遮挡。此项不启动下载，也不创建 `nodes.dat`。 |
| `http_limit` | 在 860 × 560 窗口中逐项检查 **连接上限** 的自动、1、2、4、8、16。用回环服务验证下载中从 1 调到 2 不重复探测，降回 1 时保留已开始的分段。核对重启、恢复自动、暂停时断点不变、续传只取缺失区间和最终文件内容。 |
| `source_refresh` | 用本机消息模拟扩展发送同名公开链接，核对只填入编辑框、未发请求且接管回执撤回。另用回环文件在 90% 处变更版本，检查保留断点、另存副本、确认从头下载及原任务标识、名称、目录和文件内容。 |
| `inspect_ui` | 在本机无外发代理上验证手动触发单字节探测、采用文件名、只检查所选 HLS 子清单、不抓取媒体分片和取消后保留草稿。 |
| `media_picker` | 通过本机消息提交两条 HLS 主清单，检查逐项选择 720p 和带普通话音轨的 1080p、重复合并、取消及暂停入队。代理只应收到清单请求。DASH 和实际双轨封装另见 Rust 用例。 |
| `native_pickers` | 打开并取消 Windows 原生种子选择、任务目录、默认目录和更新清单对话框，确认设置、任务和目录内容未改变。 |
| `material_ui` | 在 **外观与声音** 中核对拖动预览、键盘微调、松开恢复、取消和跨页保存。保存 55% 透明度并重启，在底栏原调节位置点击和拖动，确认没有滑块、标签或百分比，预览和已保存的设置都不变。另测三个效果开关的取消、保存、重启及恢复默认。 |
| `paper_ui` | 在临时配置中预设 100% 透明度并静音。检查 1080 × 700 窗口中搜索框聚焦后尺寸不变、空白处的纸花、信纸折成鸟、自画航线、单击起飞及按 Esc 或再次单击信封召回。重启后在 860 × 560 窗口复核透明度与静音设置。全程不应产生任务。 |
| `transfer_sounds` | 同时开始多个任务应静音，完成合并提示，失败独立提示，重启和静音模式无额外声效。这里只检查应用请求的提示音事件。 |
| `magnet_files` | 以缓存的本地样本测试 860×560 窗口、填充分片隐藏、磁力预选、取消和二次修改、混合来源确认及重启后只保留选中文件。无需公网。 |
| `bt_reselect` | 用临时目录中的已暂停磁力任务检查空选择、取消、补选、重启、取消部分勾选和全选。模拟读取与保存时缓存缺失，应保留原任务及选择，不创建下载文件。 |
| `integrated_ui` | 用本机消息帧打开任务确认窗口，检查动态分段和本地多文件种子选择。 |
| `browser_bridge_v2` | 无窗口握手与来源校验、独立撤回、已有任务打开详情、重名拦截、单行 F2 编辑和修改链接后解除接管、数据库写锁期间延后成功回执、确认后立即关窗。 |
| `tray_smoke` / `tray_controls` | 最小化后继续传输、托盘图标、二次启动恢复、关闭偏好、右键退出和图标清理。 |
| `window_restore` | 在非默认大小和位置下验证最大化、还原、双击标题栏、最小化及隐藏后唤回，检查窗口能回到原位置和大小。 |

若只需复测单任务连接上限与四个空列表，沿用上面的诊断版和环境变量，分别执行 `qa/http_limit.py` 和 `qa/empty_sections.py`。

```powershell
foreach ($suite in 'http_limit', 'empty_sections') {
    python -B -X utf8 qa/qa_desktop.py python -B -X utf8 -u "qa/$suite.py" $exe
    if ($LASTEXITCODE -ne 0) { throw "Failed $suite" }
}
```

在带 Windows 资源管理器和通知区的交互式测试桌面上单独运行托盘套件，不经 `qa_desktop.py`。

```powershell
foreach ($suite in 'tray_smoke', 'tray_controls') {
    python -B -X utf8 "qa/$suite.py" $exe
    if ($LASTEXITCODE -ne 0) { throw "Failed $suite" }
}
```

本机消息测试直接调用程序的标准输入输出协议，不要求注册真实浏览器。实际扩展加载还需单独验证。诊断版和普通版共用 Cargo 输出路径，发布前重新构建普通版，避免把诊断版交给 `-SkipBuild`。

### 侧栏和搜索

1. 在临时配置中添加两个视频和一个文档，文件名都含 `demo`。让第一个视频下载完成，将第二个视频移入回收站，暂停文档。分别在 1080 × 700 和 860 × 560 窗口检查 **视频**、**音乐**、**压缩包**、**文档**、**软件**、**其他** 六个分类，无需滚动即可看到全部分类。
2. 按 **Ctrl+F** 搜索 `DEMO`。确认 **全部任务** 显示 2，**下载中**、**已完成**、**回收站**、**视频**、**文档** 各显示 1，其余分类的数字留空。切到 **音乐**，确认列表为空，搜索词和其他栏的计数不变。改搜来源链接的一部分，再分别用搜索框的 **×** 和 **Esc** 清除搜索。
3. 补足一屏以上的任务，勾选多行并向下滚动。再点当前栏，确认勾选和滚动位置不变。切换栏目时勾选应清空，列表回到顶部。将全部任务移入回收站，在 **全部任务** 中确认分类区收起，还原一项后六个分类同时恢复。

### 回收站和本地文件

只用临时配置和专用下载目录中的测试文件。按 **Ctrl+1** 至 **Ctrl+4**，依次核对全部任务、下载中、已完成、回收站，确认编辑搜索框时不切换视图。

1. 在前三个视图分别取消、确认行内移除。验证移入回收站和还原均保留已完成文件的内容。重启后回收站记录仍在。对未完成任务，确认界面说明可能清理临时数据。
2. 分别测试单条永久删除和清空回收站。每次新打开确认框，**同时删除本地文件** 应默认勾选。检查取消操作没有副作用，取消勾选后点 **仅删除记录** 会保留文件，默认确认时只删除目标记录及其可核实的文件。
3. 准备缺少文件身份信息的旧记录、同名同大小的替换文件、被占用文件和其他任务共用的路径。检查不能安全删除时保留记录及相应文件，提示原因并允许只删记录。验证批量预检失败时其他文件也保留。另测文件已不存在时可清理记录。
4. 在多文件 BT 任务中补选、取消部分勾选并重启。检查删除范围包含该任务以前下载过的文件，且保留原始种子、从未选择的文件及用户另放入目录的文件。模拟删除中断后再次核对文件和记录，已删除的文件无法通过数据库回滚恢复。

### 界面和动效手动复核

1. 在默认与最小窗口核对左上角的纸鸟和 Paperwing 花体字标。检查主窗口底栏没有材质滑块、两端标签或透明度百分比。打开 **设置 → 外观与声音**，点击 **高斯模糊** 和 **液态玻璃**，核对透明度分别为 0% 和 100%。拖动时设置面板只保留调节控件，松手后恢复。分别验证取消、保存和重启。
2. 单击信封检查信纸折成鸟、起飞、返回和展开。按住信封画折返航线后松手，分别验证飞行中再点信封和按 **Esc** 召回。点击玻璃空白处检查纸花，点击任务按钮或拖动滑块时不应误触。
3. 分别关闭 **靠近加深蓝色**、**折纸花藤**、**界面动效**，核对保存、重启、恢复默认和取消。比较鼠标靠近及移开后的侧栏，确认关闭效果不影响选中、下载或其他按钮。

### 不使用真实剪贴板的链接测试

上面的 `first_close.py`、`all_tasks.py`、`multiple_incoming.py` 和 `minimized_links.py` 都只需要一个位置参数，即程序的完整路径。`multiple_incoming.py` 与 `minimized_links.py` 会核对私有桌面名称，须经 `qa/qa_desktop.py` 启动。两者直接使用本机消息协议和不向外转发的回环代理，不要求注册或启动浏览器。

`minimized_links.py` 的完整测试需要 `frame-trace`。它在子进程中设置 `PEREGRINE_NO_CLIPBOARD=1` 和 `PEREGRINE_QA_CLIPBOARD_EVENTS=1`，仅向测试窗口发送固定样本消息，不读取也不改写真实剪贴板。用普通发布版时，改为下列命令并加 `--browser-only`，只验证浏览器请求和原草稿的恢复。请根据实际解压目录设置 `$releaseExe`。

```powershell
$releaseExe = (Resolve-Path '.\dist\Paperwing\Paperwing.exe').Path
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

脚本只运行 Paperwing 和本机回环服务。数据量 32 MiB，每条连接上限 8 MiB/s。支持 Range 时交替测试 1 个和 8 个连接槽各三次，另测一次服务器忽略 Range 时的行为。计时从收到首次 GET 到最终文件出现，排除应用启动、界面操作、摘要验证及数据库确认耗时。脚本核对文件长度、SHA-256、并发请求峰值和无 Range 时的 GET 次数。记录中位数时保留这些条件，结果仅说明该环境下的分段调度表现。

磁力吞吐量用例默认忽略，需单独运行。它使用一个已知的本机对等端和 16 MiB 固定数据，分别记录元数据获取和包含准备及校验的分片传输耗时。此用例关闭 DHT，不能衡量公网找源速度。

```powershell
cargo test --locked --release --bin paperwing loopback_magnet_throughput -- --ignored --nocapture
```

## 画面和帧时间

`desktop_smoke.py` 会输出本次测试目录，`gui-test.ps1` 把截图放在该目录的上一级。用实际输出路径替换下面的文件名。圆角检查分别拟合四个角，允许最多两个物理像素的轮廓误差。

```powershell
python -B -X utf8 qa/sheet_corners.py desktop-add.png desktop-settings.png desktop-details.png desktop-confirm.png
```

在交互式测试桌面继续使用上述诊断版，保持测试窗口位于前台，为三种材质强度各生成一个 CSV。只测界面时可加 `--ui-only` 跳过本机下载。

```powershell
foreach ($value in 0, 50, 100) {
    $csv = Join-Path $env:TEMP ("paperwing-$value-" + [guid]::NewGuid() + '.csv')
    python -B -X utf8 qa/frame_qa.py $exe $csv --transparency $value
    if ($LASTEXITCODE -ne 0) { throw "Frame check failed at $value" }
    Write-Output $csv
}
python -B -X utf8 qa/frame_qa.py --analyze $csv
```

记录包含界面渲染时间戳、窗口前台状态、动画请求、当前栏目和显示器标称刷新率。百分位数统计动画期间相邻渲染回调的间隔。输入和引擎事件也会触发渲染，因此这些数值不能直接换算成显示器实际呈现的帧数。

## 发布前联调

### 首发附件与签名清单

核对 [Paperwing 1.0](https://github.com/arekan556/Paperwing/releases/tag/v1.0.0) 的标签 `v1.0.0`、`Cargo.toml` 版本、`Paperwing.exe` 产品名和版本资源。桌面更新清单的 `application` 应为 `paperwing`，`platform` 为 `windows-x64`，`version` 为 `1.0.0`。

- 首发应有五个附件。用 `SHA256SUMS.txt` 核对 `Paperwing-Windows-x64.zip`、`Paperwing-Extension.zip`、`manifest.json` 和清单指向的 `pf-<SHA256>.pff`。对照文件名、字节数和摘要检查完整包。
- 解压桌面包，核对 `Paperwing/Paperwing.exe` 和包内 `Paperwing/SHA256SUMS` 的各条记录。独立扩展 ZIP 的根目录应有扩展清单 `manifest.json`，共 13 个文件，逐一对照桌面包内的 `browser/extension`。
- 1.0 首发建立后续增量基准，清单中的 `delta` 应为 `null`，不应附带 `.pfd`。同版本不会重复安装，更高版本升级和差分回退使用下文的隔离样本验证。

### 既有配置与任务

在专用测试账户中，用含暂停任务、已完成文件和自定义设置的测试配置验证迁移。分别检查默认目录 `%LOCALAPPDATA%\PeregrineFalcon` 和显式指定的 `PEREGRINE_HOME`，核对队列、历史、断点和已保存的更新策略。通过回环服务确认只请求缺失区间，旧记录缺少文件身份时不能凭文件名删除下载。

用应用标识不匹配的签名清单和混有旧程序的便携目录做反例，确认客户端拒绝更新且程序文件未改变。按[浏览器迁移说明](browser/README.md#从旧版升级)重新注册，核对扩展 ID、原有权限和接管规则。

### 真实 Chrome 和 Edge 自测

在专用 Windows 测试账户和浏览器配置中，按[安装说明](browser/README.md)分别测试 Chrome 和 Edge。浏览器本机注册作用于当前 Windows 用户，单独设置 `PEREGRINE_HOME` 不能隔离注册表。

1. 在 Edge 和 Chrome 106 及以上版本分别注册、加载并检查扩展 ID、弹窗顶部的品牌小图标、版本与桌面握手。首次使用两项可选开关均应关闭，手动发送和一次性查找应可用，不要求下载管理或长期网站访问权限。
2. 单开 **自动接管下载**，分别测试拒绝和授予 `downloads`。授权后关闭弹窗再重启浏览器，无须重复授权即可接管符合规则的安全 HTTPS 下载。核对默认 0 MiB、正门槛、未知大小、例外域名、查询参数、跨源跳转、管家引导器与伪装安装包。确认 **记录** 中区分已跳过、未接管、已发送和已接管，不含网址、文件名或本地路径。检查本次会话最多 12 条，15 分钟后过期。
3. 用受控的慢速文件检查确认入队前浏览器继续传输。连续点击多个链接，核对所有请求进入一个 **新建下载** 列表，重复请求只增加行内合并计数。提交勾选的项目后，未勾选的下载仍由浏览器处理。另用小文件核对 `onDeterminingFilename` 不改文件名，等待保存最多 12 秒，取消或出错提前放行。拒绝、编辑草稿链接、主机断开、超时、规则修改、权限撤销时，扩展不应取消原下载。只有成功入队后才可取消仍匹配且进行中的原任务。浏览器先完成应保留文件。另测入队后桌面下载失败，确认不会自动重启已取消的浏览器任务。桌面端收到有效的接管任务后，核对弹窗字节数与桌面进度一致。总大小未知、仅手动发送或未收到进度时不应画百分比环。
4. 单开 **网页资源悬浮栏**，核对 `webRequest`、`http://*/*` 和 `https://*/*` 的独立授权及撤销。使用可控的公开资源页核对自动显示、无资源时隐藏、拖动、收起、按页隐藏、延迟播放、筛选、多选、切换 BT/eD2k、发送单项和多项。扫描时桌面端不应出现下载草稿，切换页面后不得发送上一页的结果。
5. 两项都开时，核对用户直接左键点击已识别的磁力、eD2k 或迅雷链接，模拟点击及未识别链接不应被截获。发送失败时检查 **交还浏览器** 和 **忽略本次接管**。若桌面已收到协议链接，再取消确认应无新增任务。
6. 在弹窗和悬浮栏中用超过 100 条链接的页面搜索末尾资源，再按类型和大小筛选。每页最多 20 行，翻页保留勾选，**全选本页** 和 **反选** 不改变其他页。核对本页外数量、**清空勾选**、分卷缺号和单卷发送。一次勾选超过 100 条或 128 KiB 时应提示分批操作，并保留之前的勾选。用公开的 HLS 和静态 DASH 样本检查视频来源切换，确认桌面端能逐项选择画质与音轨。另测加密或直播清单应被拒绝。
7. 对已暂停的普通 HTTP 任务，先点 **更换链接 → 从浏览器获取新链接**。用扩展发送单条同名公开 HTTPS 直链，核对只填入编辑框，浏览器保留原下载。未开启等待、名称不符或一次发送多条时，不能覆盖原链接。
8. 分别撤销两项授权，再确定右键和弹窗手动发送仍可用。移除测试扩展和本机注册，检查 Edge 是否仍沿用 Chrome 注册。

### 两个真实版本的隔离升级

脚本需要 Python 的 `cryptography` 和 Pillow。准备两份不同版本、内置同一公钥的 Paperwing 测试包。用较低版本的完整目录作为[发布工具](docs/RELEASING.md)的增量基准。可用独立测试密钥签发的本地样本，例如 `1.0.0` 升至 `1.0.1`。测试样本无需公开发布。

将下列路径改为实际位置。发布目录必须有有效的签名清单、对应的 `.pfd` 和 `.pff` 文件，以及唯一一份匹配的 `Paperwing-Windows-x64.zip`。没有增量包的发布目录无法运行这组完整测试。为保持离线，使用未预置外部镜像且清单中没有 `full_url` 的本地测试发布目录。

```powershell
$env:PEREGRINE_QA_FEED = (Resolve-Path '.\dist\candidate').Path
$old = (Resolve-Path '.\previous\Paperwing\Paperwing.exe').Path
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

从[官网](https://arekan556.github.io/Paperwing/)和 [GitHub 发布页](https://github.com/arekan556/Paperwing/releases/latest) 检查桌面包、独立扩展包和 [SHA256SUMS.txt](https://github.com/arekan556/Paperwing/releases/latest/download/SHA256SUMS.txt) 下载。正式更新源为 `https://github.com/arekan556/Paperwing/releases/latest/download/manifest.json`。

在独立配置中使用发布者预置或提供的 HTTPS 清单地址，检查签名、下载路径、重定向和缓存刷新。核对全新配置默认手动更新，启动时不检查。按所选策略分别核对提示、自动下载及重启条件。另在临时副本中核对过期或同版本清单拒绝替换、新版启动失败回滚、手动加载的扩展重新加载。移动或复制测试程序时保留原文件名及配套目录。

上述步骤是复测方法。写测试报告时请分别列出实测环境、运行的命令、结果和未覆盖的场景，区分模拟 API、真实窗口和正式线上渠道。

### BT 和 eD2k 网络诊断

默认测试套件只连接回环端点。公网用例由单独的环境变量和忽略标记隔离，请只对已获授权的链接单独运行。公开查询会向相应节点披露 IP 和资源哈希。

- `authorized_information_only_magnet` 与 `authorized_information_only_ed2k` 分别读取磁力元数据和服务器来源计数。前者可通过 `PF_QA_SAVE_PUBLIC_INFO` 指定新的文件路径，只保存经过校验的种子信息，不覆盖已有文件。后者不连接文件来源。
- `authorized_magnet_disk_sample` 使用独立临时目录，禁用文件上传、入站监听、局域网发现和自动端口映射。设置 `PF_QA_DISK_SAMPLE=preview` 检查文件列表与任务交接。设置 `PF_QA_DISK_SAMPLE=cached` 并用 `PF_QA_CACHED_INFO` 指向上一步的种子，检查旧任务能否以暂停状态恢复并继续下载。下载阶段限速 1 MiB/s，预览、缓存和普通模式（`1`）分别最多运行 17、16 和 62 秒。测试按分片复读校验并删除临时样本，不代表不限速吞吐量。
- `authorized_one_ed2k_part` 只在明确启用后连接来源并在内存中校验至多一个完整电驴分块。服务器给出地址不能证明该来源可上传。
