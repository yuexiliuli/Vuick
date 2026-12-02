# docs/lessons/known-env-quirks.md —— 环境已知怪癖 / 预存失败白名单

> 2026-12-02 从 AGENTS.md 迁出（去负面化）。**这是快速失效文档**：每条记录了「当时机器/当时语料/当时机制」；环境变化（换机器、换依赖版本、换夹具、修了根因）即复查，**勿把"新回归"误当"已知白名单"跳过**。
> 用法：测试/诊断遇失败，先按「失败名 + 根因」比对本表；命中 → 预存，勿复现勿当回归；未命中 → 当新问题查。

## 一、运行库 / 环境依赖

| 项 | 根因 | 判定 |
|---|---|---|
| pdfium DLL 定位 | 本机 DLL 只在 `target\debug\bin\pdf\pdfium-154.0.8035.0.dll`，测试二进制（`target\debug\deps\`）定位不到 → 全部 pdfium 依赖 fixture 测试同点失败（tests.rs「PDF 应加载完成」类） | 跑真夹具前先 `$env:VUICK_PDFIUM='<绝对路径>\pdfium-154.0.8035.0.dll'`；不设则该类测试「缺 DLL 失败」= 预存非回归 |

## 二、夹具页数上限

| 项 | 根因 | 判定 |
|---|---|---|
| 夹具页数不足 | 本地 `target/pdf测试2.pdf` = 87 页，一批断言要求 `n>120/220/259` 的用例必然失败（`grid_enter_remış_...`/`grid_zoom_resizes...`/`paged_deep_jump...` 等） | `assert!(n > 阈值, "夹具应足量页…")` 类失败 = 夹具页数预存；改用 ≥ 阈值夹具或合成 dims（`paged_viewer` 姿势免 pdfium）后这些用例才可跑 |

## 三、既有预存失败清单（stash/diff 硬证，勿当回归）

> 每条均已 git stash 到 HEAD 或 `git show HEAD:<file>` 逐字节比对证否「非本批引入」。**本清单随根因修复而失效，须更新。**

| 失败 | 根因 | 硬证 |
|---|---|---|
| `grid_enter_renders_container_with_derived_virtualized_cards` / `grid_zoom_resizes_cards_and_refetches_thumbnails` | 87 页夹具 < 120 断言 | `git show 73c901c:...` 断言逐字节恒等 + 夹具 87 页未变 |
| `recolor_switch_partial_refresh_when_visible_cover_evicted` | 阅读态 recolor 刷新时序（可见集应在位） | 测试文件本批未改；scope 计算在 `open/recolor.rs:48` 与 `ops.rs:1276`（评审批外） |
| `a_measure_two_stage_base_image` | 时序 flake（帧 27 > 预算 12） | HEAD stash 复跑同值 `Some(27)` |
| `grid_rotation_e2e_ensure_consumes_pending_and_clears` | 时序 flake（3/3 快退；合成孪生全绿，作者自注时序不确定） | 未按盲改处理，待 owner 核 |
| `recolor_switch_sends_zero_raster_commands` / `recolor_switch_refreshes_only_visible_set` | 断言级失败（`VUICK_PDFIUM` 设置时才到达断言；`gpu_recolor_gate()` 测试内默认 False，R8 分支不执行） | 2026-12-02 stash 到 HEAD 复跑同位同断言 0 passed/1 failed——**HEAD 基线即红**，非战役回归（路径隔离：两测试走连续模式、无缩放/无叠加层，不触战役改动） |
| `navigate_gen_drops_stale_queued_renders` | tests.rs:8910 断言 panic（0.05s 快速；VUICK_PDFIUM 下可达断言） | 2026-12-02 stash 到 HEAD 复跑同位同断言 0 passed/1 failed——**HEAD 基线即红**，预存非回归（tests.rs 本战役未改） |

## 四、批量级联失败（非真失败）

| 现象 | 根因 | 判定 |
|---|---|---|
| 全 crate 大批失败呈 `PoisonError` 级联 | 首测带**全局锁 panic**（`test_util::lock`）→ 同进程后续测试全食 poison | 隔离跑（`--test-threads=1` 或排除首测）看真实集合；批量级联 ≠ 真失败 |
| cargo `test result: FAILED` 误读为「0 测试」 | 尾段是空 doctest target | 抓汇总用 `Select-String "test result:|Running"` / `-Last 25`，**禁 `-Last 3/4`** |

## 五、headless 盲区（fake 调度器，非真失败但机制≠生产）

| 盲区 | 现象 | 判定 |
|---|---|---|
| GPU 像素 / 着色器 | `#[cfg(test)]` 下 `gpu_gate_env_default()` 默认关 → R8 缩略图不显红、GPU 路径全绿 | GPU 语义以真机为准（K23②）；headless 只用 `painted_recolor_sprites`/`RecolorSprite` 类 primitive 断言 |
| 跨线程 / 平台时序 | fake 调度器无跨线程唤醒 → 泵/事件/渲染时序类「无静默竞争」headless 证不了 | 标「代理验证、未真机」，验收闭环 = 真机复验 |
| 「全同帧」假象 | 特性 gate（loading/reduce_motion/空档）会静默关动画 | 先查 gate 再定 bug（K225 前置三查） |

## 六、本机工具怪癖

| 项 | 说明 |
|---|---|
| rg 不一定在 PATH | 用 grep/glob 代替 |
| 调试/发布构建比 | debug ≈ release 的 ~10×（看相对变化与 stable 子项，禁看绝对值） |
| 数据批处理 | 用 python，勿手算 |
