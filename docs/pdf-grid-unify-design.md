# 包8：Grid 并入共享内容管线——分阶段重构设计（设计子 agent·只读）

> 定位：设计先行、实现后置（需人工 GUI 复验交互/几何后方可提交）。本文只锁定「并什么、怎么分阶段、每阶段判什么」；实现前各阶段须 quote 级核对两侧函数体（K228/K221），本表落点为概指、行号可漂移。
> 依据：用户领域洞察「三态表面一份其实是 3 份」；当前 HEAD = Continuous/Facing 已半合一（page_mode + paged_layout_cell 指纹），Grid 仍是第二套平行管线，与阅读侧镜像 ~10 组机制。

## 1. 现状核对表（10 组镜像 → 合并/共享/保留判定）

| # | 镜像机制 | Grid 侧落点 | 读侧落点 | 判定 | 理由（一句） |
|---|---|---|---|---|---|
| 1 | `grid_scroll` ↔ `scroll` | view.rs:1278；thumbs.rs:40 取 `-offset().y` | ensure.rs:12 | **共享容器骨架 + 模式参数映射** | 都是「offset_y→可见页区间」数学，但 row 映射 vs band 扫描公式不同，公式保留模式参数 |
| 2 | `grid_zoom` ↔ `zoom` | view.rs:1272；open/grid.rs:99 `set_grid_zoom` | zoom.rs 共享钳 | **保留分离** | grid_zoom=列数钳（2..9 列，K167 推导独立），zoom=渲染密度；合并破坏列数钳不变式 |
| 3 | `grid_thumbs` ↔ `slots` | view.rs:1283 | view.rs slots[p].cover | **共享位图缓存内核 + 槽扩展** | 底层都是 RenderImage+recolor epoch 缓存；网格独有「请求时卡宽分桶 + 低清 QUICK 桥」（K232） |
| 4 | `grid_gen` ↔ `nav_gen` | view.rs:1312 + worker 镜像 | view.rs:1047 | **共享世代抽象、保留双实例** | 机制同构（gen++→worker 按 gen drop），但网格风暴与读侧在途**解耦**（view.rs:1307-1310 明文），合并单 gen 有污染风险 |
| 5 | `grid_storm/grid_scroll_dir` ↔ `speed_state/scroll_dir` | view.rs:1294/1301 | view.rs:1033/1041 | **共享方向信号源 + 保留风暴位** | 方向探测（scroll_dir）同构可共用；降级策略不同（读侧降密度 vs 网格只补空+超前行） |
| 6 | `grid_bytes` ↔ `tile_bytes` | view.rs:1316 | tiles/budget.rs | **共享字节账+预算框架** | 同为 saturating 记账 + LRU 上限；网格保活窗几何参数化 |
| 7 | `grid_prewarm` ↔ F4 走廊 | open/grid.rs:140/195；ensure.rs:908-976 | ensure.rs:496/831 corridor | **共享预熟走廊（首选合并）** | ensure.rs:949 注释「逻辑逐字一致，仅复用」——最强证据，纯 worker 通信+推送节流比较，零几何 |
| 8 | `schedule_grid_thumbs` ↔ `schedule_tiles` | tiles/thumbs.rs:31 | tiles/schedule.rs:14 | **共享调度器骨架** | 区间→派发→去重→通道→世代 同构；网格「卡宽分桶 + 桥」作扩展 |
| 9 | `collect_grid_results` ↔ `collect_tile_results` | tiles/thumbs.rs:240 | tiles/collect.rs:20 | **共享回收器骨架** | worker 回传→入槽→记账→drop 释放 同构；按请求桶打戳作参数 |
| 10 | `evict_grid_thumbs` ↔ `evict_tiles` | tiles/thumbs.rs:300 | tiles/evict.rs:27 | **共享淘汰器** | LRU+预算+保活窗同构；保活窗区间公式参数化，禁动可视区间公式本身 |

派生结论：**7/8/9/10 + 4 + 6 = 纯机制收敛（低风险，几何公式零触碰）；1 = 容器共享（中高风险）；2/5 = 语义保留（5 只并方向信号）；3 = 内核共享 + Grid 专属槽保留。**

## 2. 目标架构（三层）

```
SHARED_CORE（共享内核：读侧 + Grid 共用）
├─ ensure 泵骨架：每帧一次 ensure_window（读/Grid 由 mode 分派子步）
├─ 渲染位图缓存内核：RenderImage 池 + recolor epoch + 字节账（saturating 记账/LRU 上限）
├─ 调度器骨架：visible_band→派发→pending 去重→mpsc 通道→世代 gen 校验→收集入槽
├─ 预熟走廊抽象：prewarm tuple(中心,外沿带,近带,全清桶,风暴) + 推送节流比较 + worker set_prewarm
├─ 方向/速度信号源：统一 scroll_dir 探测（EMA 派生），供两侧消费
└─ 世代机制抽象：make_gen()/bump()/worker_mirror/drop_stale(gen) 模板

RENDER_MODE_PARAMS（模式参数 = 布局指纹 + 区间映射）
├─ page_mode: Continuous|Facing → paged_layout_cell 指纹 + band 扫描   （已合一，勿回退）
├─ grid 模式 → GridLayout 指纹 + row/列网格映射（grid_visible_range / row→offset）
│   └─ 派生：字节预算上限、保活窗区间公式、风暴超前行数、zoom 列数钳（K167）
└─ 切换过渡：Path-K 滑动 overlay（已三态统一，本次零改动）

GRID_EXCLUSIVE_EXT（Grid 专属扩展，挂在共享内核之上，不并入读侧）
├─ 多选：grid_toggle_select / select_range / select_all / selection_anchor（open/grid.rs:382-437）
├─ 拖拽重排：grid_drag_begin/move/release/cancel + GridDragData（open/grid.rs:445-529）
├─ 旋转动画：grid_rotate_pending → prepare/pump_grid_rotate_anim（ensure.rs:1048-1228，≤96px 旧桥图源）
├─ 缩略图卡槽扩展：请求时卡宽分桶 + QUICK 低清常驻 + FULL 就位替换 + 桥（K232）
└─ 网格入口/退出锚：grid_entry_scroll_off / grid_click_commit（open/grid.rs:22-32/542）
```

## 3. 分阶段迁移计划（每阶段一页）

> 通用路径：实现 1 大切片（先 quote 级对拍两侧函数体）→ 判别测试（撤项=红）→ 独立评审（delta+定向）→ 增量提交（K187/K205）；每阶段改动文件 ≤3（K145）。几何逐字节不变（K153），数字重推导不搬旧账（K220/K227）。

### 阶段 P1：预熟走廊统一（grid_prewarm ↔ F4 corridor）
- **目标**：两侧走廊收敛为一个 `prewarm` 抽象（tuple + 节流比较 + worker 下发），网格风暴位保留。
- **改动文件**：ensure.rs、tiles/prefetch.rs、（借）open/grid.rs 只留薄调用。
- **不变式**：读侧走廊（idle/VeryFast-rearm 前向）与网格（风暴方向超前）派发序列逐帧不变；`grid_prewarm_pushed` 节流键语义不变。
- **判别测试**：既有 `idle_prefetch_corridor_bounded_...`（tests.rs:8001）+ `corridor_rearmed_during_veryfast...`（:8922）+ grid 侧 `grid_prewarm` 相关测试；撤掉共享化=红（按 K201 写判别式）。进入网格/风暴/回看各帧 request 计数对拍。
- **回归面**：ensure.rs 泵 + prefetch 走廊模块前缀定向。
- **回滚**：单 commit，`git revert` 即全额回滚，无残留状态迁移。
- **评审清单**：worker 通信契约（set_prewarm 参数序）、节流比较相等性、风暴位传导。

### 阶段 P2：字节账 + 淘汰器统一（grid_bytes ↔ tile_bytes、evict ↔ evict）
- **目标**：共享 budget 框架 + LRU+保活窗淘汰器；保活窗几何参数化。
- **改动文件**：tiles/budget.rs、tiles/evict.rs、（借）tiles/thumbs.rs。
- **不变式**：`grid_bytes`/`tile_bytes` 账面在任意入槽/替换/逐出/清空序列下逐字节不变；保活窗（`grid_visible_range` 窗口内不逐出）不误杀不饿死（view.rs:646-650 语义）。
- **判别测试**：`evict_grid_thumbs` 窗口内页保留 + 超预算逐出 LRU 序 + 满预算入槽拒绝；对照 `evict_tiles` 距离 LRU。
- **回归面**：tiles 模块 + 字节账断言。
- **回滚**：单 commit 可逆；若共享 budget 结构调整，先 commit 抽象再切换调用点，两步各可回滚。
- **评审清单**：saturating 账不溢出（K124）、预算上限独立不串扰、保活窗区间公式参数化正确。

### 阶段 P3：调度器骨架 + 世代抽象（schedule ↔ schedule、grid_gen ↔ nav_gen）
- **目标**：调度骨架（区间→派发→去重→通道→世代校验）收敛为一个模板；世代机制模板化但仍保留 nav_gen/grid_gen 两个实例。
- **改动文件**：tiles/schedule.rs、tiles/mod.rs、view.rs（状态字段不改，仅引用共享骨架）。
- **不变式**：派发顺序（FIFO 通道序）、pending 去重键、（网格）请求时卡宽分桶、风暴只派完全无图页——全部逐帧不变。
- **判别测试**：网格滚动进入/风暴/回看 request 序列对拍 + 读侧大跳 nav_gen 清旧条目 + 网格风暴 grid_gen 步进不污染读侧在途（view.rs:1307 解耦断言）。
- **回归面**：schedule/tests + 网格风暴定向。
- **回滚**：骨架先行 commit，调用点切换后 commit，各自可逆。
- **评审清单**：世代 drop 语义不误杀、通道接收姿势（K37 detach 效果断言）、双 gen 解耦保持。

### 阶段 P4：回收器统一（collect_grid_results ↔ collect_tile_results）
- **目标**：入槽+记账+drop 释放骨架共享；按请求桶打戳作参数。
- **改动文件**：tiles/collect.rs、（借）tiles/thumbs.rs。
- **不变式**：已空 pending 逐条回收、跨桶缩放清 pending_grid、`grid_bytes` 出入账、pending_drops 释放语义不变。
- **判别测试**：收集循环触底（返回 false）+ 网格跨缩放后 pending_grid 清空 + 读侧多密度收集。
- **回归面**：collect 模块定向。
- **回滚**：单 commit。
- **评审清单**：drop 释放不漏当前显示窗（K14 窗口上下文姿势）、账一致。

### 阶段 P5：滚动/缩放单源（grid_scroll ↔ scroll 容器 + 事件管线）——**高风险，后置**
- **目标**：滚动容器/滚轮/平移事件管线单源；offset_y→可见区间映射参数化（读 band 扫描 vs 网格 row 映射）；`grid_zoom` 保留列数钳语义独立，仅入口（Ctrl+滚轮/手势）统一走 input.rs 事件分派。
- **改动文件**：input.rs、open/grid.rs、ensure.rs、render/grid.rs。
- **不变式**：进入网格的 `grid_entry_scroll_off` 锚、网格滚动行程（行距/行缓冲 GRID_ROW_BUFFER）、风暴中心推进、标尺/命中/滚动手感**逐字节不变**（K153）；退出网格恢复读侧锚不变。
- **判别测试**：进入网格居中页所在行、网格滚动到末行（含 242p 长档、sf=2 冷填）、滚动/缩放互不污染（grid_zoom 不碰 Zoom）、往返切换锚点。几何测试覆盖 zoom≠1（K190）。
- **回归面**：input + open/grid + render/grid 全链（命中/绘制/布局三路）。
- **回滚**：本阶段是几何涉及的唯一高风险面——**隔离成单 commit 独立评审**；切换前先 commit「只读重构」态（行为恒等），坏即 revert。
- **评审清单**：**必真机复验**（滚动手感/命中/网格卡交互/往返切换 / 覆盖层）；命中互斥 stop_propagation 姿势（K15）；非主事件源复位（K197）。

### 阶段 P6：状态/簿记收敛 + 残余清理（风暴状态、snapshot、清空路径、pending 一致性）
- **目标**：重复簿记字段（grid_scroll_snapshot_y 类、风暴计数）收进模式参数包；清空/释放路径统一。
- **改动文件**：view.rs（状态块）、open/release.rs、open/mod.rs。
- **不变式**：进入/退出/切模式清空时序（合集 pending/在途/字节账归零）不变；Path-K 过渡在期间不被扰动。
- **判别测试**：切换三态后 pending_grid/pending_thumb/字节账/风暴位全部归零；退出网格读侧锚恢复。
- **回归面**：open_tests + 切模式批。
- **回滚**：单 commit；若与 P5 缠结则先 P5 落定再动簿记。
- **评审清单**：清空路径双 gen 一致性、派生失效源列全（K188/K184）。

## 4. 风险与护栏

| 护栏 | 内容 |
|---|---|
| 几何逐字段锁定（K153） | `grid_visible_range`、`grid_storm_window_range`、`grid_layout` 卡位、row→offset/行缓冲、`grid_entry_scroll_off` 锚、阅读 band 扫描——**公式与数值一律不动**，调度重构只可改「何时派」不可改「派到哪/画在哪」 |
| K232 双档保留 | QUICK 低清常驻上屏 + FULL 就位替换 + 跨带桥语义 = 硬约束；任何阶段不得单密度化 |
| K167 列数钳 | `grid_zoom_limits_for_cols` 推导与 `GRID_MAX_COLS/MIN_COLS` 不变式不碰；zoom 与 grid_zoom 永不合并 |
| 世代解耦 | grid_gen 与 nav_gen 保留两个实例，仅共享机制模板——合并单 gen = 在途污染回归 |
| 安全面（K124） | 共享字节账保持 saturating 记账 + 独立预算上限，防溢出/串扰 |
| 并发/通道（K37） | 回收/预熟骨架共享后需效果断言（pending 实被消费），防「构造过≡未执行」假绿 |
| 改动文件数 | 每阶段 ≤3 文件；>3 → 先 explore 钉落点再切 slice（K145，网格线 3-slice 先例顺） |
| 真机复验时机 | **P5 后必真机**（滚动手感/命中/切换锚）；**P6 后必真机**（清理时序）；P1-P4 纯机制头 hideless+判别测试即可，但整体提交前仍需一次 GUI 复验 |

## 5. 工作量 / 优先级总览

| 阶段 | 预计行数 | agent 轮次 | 风险 | 价值 | 备注 |
|---|---|---|---|---|---|
| P1 预熟走廊统一 | ~-120（净删重复） | 2（实现+评审） | 低 | **最高（最快见效）** | 证据最强（ensure.rs:949 逐字一致注释）；零几何 |
| P2 字节账+淘汰器 | ~-100 | 2 | 低 | 高 | 参数化保活窗需要小心 |
| P3 调度骨架+世代 | ~-150 | 2-3 | 中 | 高 | 双 gen 解耦是唯一坑 |
| P4 回收器统一 | ~-80 | 2 | 低 | 中 | 独立小切片 |
| P5 滚动/缩放单源 | ~+40/-120 | 4（实现+评+真机+nits） | **最高** | 中 | 唯一碰几何/交互，必须真机 |
| P6 簿记收敛+清理 | ~-90 | 2-3 | 中 | 中 | 依赖 P5 落定 |

- **最快见效**：P1（预熟走廊统一）——纯 worker 通信收敛，一行几何不碰，净删重复，单 commit 可回滚。
- **不建议做（维持现状）**：① grid_zoom 与 zoom 合并（语义冲突：列数钳 vs 渲染密度，K167 不变式）；② grid_gen/nav_gen 合并单 gen（在途污染风险）；③ storm 与 speed_state 状态机全合并（降级策略不同，只并方向信号源）；④ 网格专属扩展（多选/拖拽/旋转/槽）任何「并入读侧」企图——它们是 Grid 独有能力，保留挂靠即完。

## 6. 不实现原因留档（供 commit 消息与交接）

- 本设计在无人值守战役中**定为「设计先行、实现后置」**：Grid 是第二套平行管线但含独特交互（多选/拖拽重排/旋转动画/缩略图槽），且几何/调度/命中全链被大量既有测试锁死（K153 逐字节）。
- 仅 headless 绿不能证明「真机滚动手感/网格卡交互/往返切换锚」符合用户预期（K49/K52/K137）；P5/P6 触碰交互与几何，**提交硬闸 = 人工 GUI 复验通过后**（K52/K141）。
- 因此本包不在此无人值守会话内端到端实现，只沉淀可落地分阶段方案；后续有人工 GUI 复验条件时按 P1→P6 顺序推进，每阶段独立验收/独立回滚。
