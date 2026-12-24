//! Mermaid 模块单测：纯解析（`parse`）与无窗口卡高（`layout::mermaid_card_height`）。
//! 走完整 `mm_layout`（需窗口/主题）的集成用例在 `element/tests.rs`（复用其 harness）。

use super::*;
use gpui::px;

/// 图类型判定：flowchart / sequence / 空。
#[test]
fn detects_diagram_kind() {
    assert_eq!(diagram_kind("graph TD\nA-->B"), MmDiagramKind::Flow);
    assert_eq!(diagram_kind("flowchart LR\nA-->B"), MmDiagramKind::Flow);
    assert_eq!(diagram_kind("sequenceDiagram\nA->>B: x"), MmDiagramKind::Seq);
    assert_eq!(diagram_kind("%% 注释\n   \n"), MmDiagramKind::Empty);
}

/// 方向解析（TD 与 TB 同向；LR/RL/BT 各识别）。
#[test]
fn parses_direction() {
    use MmDirection::*;
    assert_eq!(mermaid_graph("graph TD\nA-->B").direction, TB);
    assert_eq!(mermaid_graph("graph TB\nA-->B").direction, TB);
    assert_eq!(mermaid_graph("flowchart LR\nA-->B").direction, LR);
    assert_eq!(mermaid_graph("flowchart RL\nA-->B").direction, RL);
    assert_eq!(mermaid_graph("graph BT\nA-->B").direction, BT);
}

/// 节点形状全覆盖。
#[test]
fn parses_node_shapes() {
    let src = "flowchart TD\n\
        a[矩形]\n\
        b(圆角)\n\
        c{菱形}\n\
        d((圆))\n\
        e([跑道])\n\
        f[[子程序]]\n\
        g[(库)]\n\
        h{{六边形}}\n\
        i>旗形]\n\
        j[/平行/]\n\
        k[\\平行反\\]\n\
        l[/梯形\\]\n\
        m[\\梯形反/]\n\
        n(((双圆)))\n\
        o@{ shape: rect, label: \"@形状\" }\n";
    let g = mermaid_graph(src);
    let g = &g;
    for (id, want) in [
        ("a", MmShape::Rect),
        ("b", MmShape::Round),
        ("c", MmShape::Diamond),
        ("d", MmShape::Circle),
        ("e", MmShape::Stadium),
        ("f", MmShape::Subroutine),
        ("g", MmShape::Cylinder),
        ("h", MmShape::Hexagon),
        ("i", MmShape::Asymmetric),
        ("j", MmShape::Parallelogram),
        ("k", MmShape::ParallelogramAlt),
        ("l", MmShape::Trapezoid),
        ("m", MmShape::TrapezoidAlt),
        ("n", MmShape::DoubleCircle),
        ("o", MmShape::Rect),
    ] {
        let n = t_nodes(g, id);
        assert_eq!(n.shape, want, "节点 {id} 形状");
    }
    let o = t_nodes(g, "o");
    assert_eq!(o.label, "@形状", "@{{}} 语法取 label");
}

fn t_nodes<'a>(g: &'a MmGraph, id: &str) -> &'a MmNode {
    g.nodes.iter().find(|n| n.id == id).unwrap_or_else(|| panic!("无节点 {id}"))
}

/// 边型全覆盖（粗线/虚线/圆端/叉端/双向/实线）。
#[test]
fn parses_edge_kinds_and_labels() {
    let src = "flowchart TD\n\
        A ==> B\n\
        B -.-> C\n\
        C --o D\n\
        D --x E\n\
        E <--> F\n\
        F -- 文字 --> G\n\
        G --- H";
    let g = mermaid_graph(src);
    let expect: Vec<(MmEdgeKind, Option<&str>)> = vec![
        (MmEdgeKind::ThickArrow, None),
        (MmEdgeKind::DottedArrow, None),
        (MmEdgeKind::CircleEnd, None),
        (MmEdgeKind::CrossEnd, None),
        (MmEdgeKind::BothArrow, None),
        (MmEdgeKind::Arrow, Some("文字")),
        (MmEdgeKind::Line, None),
    ];
    assert_eq!(g.edges.len(), expect.len(), "边数 {}", g.edges.len());
    for (i, (kind, lab)) in expect.iter().enumerate() {
        assert_eq!(g.edges[i].kind, *kind, "边[{i}] 类型");
        assert_eq!(g.edges[i].label.as_deref(), *lab, "边[{i}] 标签");
    }
}

/// 链式边 `A-->B-->C` 展开成两条；并行 `&` 拆成两条链路；`&` 后裸节点续接同一 source。
#[test]
fn parses_chained_and_parallel_edges() {
    let g = mermaid_graph("flowchart TD\nA-->B-->C");
    assert_eq!(g.nodes.len(), 3);
    assert_eq!(g.edges.len(), 2);
    assert_eq!((g.edges[0].from.as_str(), g.edges[0].to.as_str()), ("A", "B"));
    assert_eq!((g.edges[1].from.as_str(), g.edges[1].to.as_str()), ("B", "C"));

    let g2 = mermaid_graph("graph TD\nA --> B & C --> D");
    assert_eq!(g2.edges.len(), 2);
    assert!(g2.edges.iter().any(|e| e.from == "A" && e.to == "B"));
    assert!(g2.edges.iter().any(|e| e.from == "C" && e.to == "D"));

    // `X --> Y & Z`：`&` 后裸节点 Z 复用前一条边的起点 X（X→Y 与 X→Z）。
    let g3 = mermaid_graph("flowchart LR\nX[引擎] --> Y[阶段1] & Z[阶段2]\nY --> W\nZ --> W");
    assert_eq!(g3.nodes.len(), 4);
    assert_eq!(g3.edges.len(), 4);
    assert!(g3.edges.iter().any(|e| e.from == "X" && e.to == "Y"), "X→Y");
    assert!(g3.edges.iter().any(|e| e.from == "X" && e.to == "Z"), "X→Z");
    assert!(g3.edges.iter().any(|e| e.from == "Y" && e.to == "W"), "Y→W");
    assert!(g3.edges.iter().any(|e| e.from == "Z" && e.to == "W"), "Z→W");
    let l = |id: &str| g3.nodes.iter().find(|n| n.id == id).unwrap().label.clone();
    assert_eq!(l("X"), "引擎");
    assert_eq!(l("Y"), "阶段1");
    assert_eq!(l("Z"), "阶段2");
}

/// 注释 `%%` 不解析成节点/边。
#[test]
fn ignores_comments() {
    let g = mermaid_graph("graph TD\n%% 标题注释\nA[开始] %% 行尾注释\nB --> C");
    assert_eq!(g.nodes.len(), 3, "A/B/C，注释不产节点");
    assert_eq!(g.edges.len(), 1);
    assert_eq!((g.edges[0].from.as_str(), g.edges[0].to.as_str()), ("B", "C"));
    assert_eq!(t_nodes(&g, "A").label, "开始");
}

/// subgraph 分组：成员登记 + 嵌套深度。
#[test]
fn parses_subgraphs() {
    let src = "flowchart TD\n\
        subgraph 外[外层]\n\
        A-->B\n\
        subgraph 内[内层]\n\
        C-->D\n\
        end\n\
        E-->A\n\
        end\n\
        F-->G\n";
    let g = mermaid_graph(src);
    assert_eq!(g.subgraphs.len(), 2, "两个 subgraph");
    let outer = g.subgraphs.iter().find(|s| s.title == "外层").unwrap();
    assert_eq!(outer.depth, 0);
    assert_eq!(outer.nodes.len(), 5, "外层含 A/B/C/D/E（F/G 在分组外）");
    let inner = g.subgraphs.iter().find(|s| s.title == "内层").unwrap();
    assert_eq!(inner.depth, 1);
    assert_eq!(inner.nodes.len(), 2);
    assert!(inner.nodes.iter().all(|id| outer.nodes.contains(id)), "内层成员也在外层");
}

/// classDef/class/style → 每节点最终配色（hex 简写 `#9f6`→`#99ff66`；style 覆盖 class）。
#[test]
fn parses_class_styles() {
    let src = "flowchart TD\n\
        classDef green fill:#9f6,stroke:#333,stroke-width:2px\n\
        classDef red fill:#f66\n\
        A[启动] --> B[处理]\n\
        class A green\n\
        class B green\n\
        style B fill:#4488ff\n";
    let g = mermaid_graph(src);
    let a = g.styles.get("A").unwrap();
    assert_eq!(a.fill, Some(0x99ff66), "`#9f6` 展开成 #99ff66");
    assert_eq!(a.stroke, Some(0x333333), "stroke:#333 → #333333");
    assert_eq!(a.stroke_width, Some(2.0), "stroke-width:2px");
    let b = g.styles.get("B").unwrap();
    assert_eq!(b.fill, Some(0x4488ff), "`style B` 覆盖 `class B` 的 fill");
}

/// 序列图：participant/actor 别名、六种箭头、激活速记、Note、loop/alt/else 片段。
#[test]
fn parses_sequence_basics() {
    let src = "sequenceDiagram\n\
        participant U as 用户\n\
        actor A\n\
        U->>+A: 登录\n\
        Note over U,A: 校验\n\
        A-->>-U: 成功\n\
        alt 失败\n\
        A--xU: 错误\n\
        else 超时\n\
        U->A: 重试\n\
        end\n";
    let seq = mermaid_seq(src);
    assert_eq!(seq.participants.len(), 2);
    assert_eq!(seq.participants[0].label, "用户");
    assert!(seq.participants[1].is_actor);
    assert_eq!(seq.messages.len(), 4);
    assert_eq!(seq.messages[0].text, "登录");
    assert_eq!(seq.messages[0].act, 1, "`->>+` 激活速记");
    assert_eq!(seq.messages[1].arrow, MmSeqArrow::Dotted, "`-->>` 虚线实心");
    assert_eq!(seq.messages[1].act, -1, "`-->>-` 收激活");
    assert_eq!(seq.messages[2].arrow, MmSeqArrow::DottedCross, "`--x` 虚叉");
    assert_eq!(seq.notes.len(), 1);
    assert_eq!(seq.notes[0].pos, MmSeqNotePos::Over);
    assert_eq!(seq.fragments.len(), 1);
    assert_eq!(seq.fragments[0].kind, MmSeqFragmentKind::Alt);
    assert_eq!(seq.fragments[0].else_titles.len(), 1);
    assert_eq!(seq.fragments[0].else_titles[0].as_deref(), Some("超时"));
    // 行模型：开/片/last/关。
    assert!(seq.rows.iter().any(|r| matches!(r, MmSeqRow::FragOpen(_))));
    assert!(seq.rows.iter().any(|r| matches!(r, MmSeqRow::FragElse(Some(_)))));
    assert!(seq.rows.iter().any(|r| matches!(r, MmSeqRow::FragClose(_))));
}

/// 无窗口卡高：flowchart 按层数 / 方向不同；sequence 按行数；空图固定。
#[test]
fn card_height_window_free() {
    // TB：3 层 → 30 + 3*84（秩距） + 8 = 290（留足容纳边线+标签）。
    assert_eq!(mermaid_card_height("graph TD\nA-->B-->C"), px(290.));
    // LR：按单层最多节点数（max_row=1）→ 30 + 1*52 + 8 = 90。
    assert_eq!(mermaid_card_height("flowchart LR\nA-->B-->C"), px(90.));
    // 空图。
    assert_eq!(mermaid_card_height("%% nothing\n"), px(140.));
    // sequence：46 头 + 2 消息 52 + 16 = 114。
    assert_eq!(mermaid_card_height("sequenceDiagram\nA->>B: x\nB-->>A: y"), px(46. + 2. * 26. + 16.));
}

/// 仅空 subgraph / 样式的 flowchart LR/RL 无 placed 节点：卡高保持最小空图高度，
/// 空图 hint（`paint_empty_hint` 画在 `oy + EMPTY_HINT_TOP`，行高 `EMPTY_HINT_LINE_H`）
/// 不得越出卡高；非空 subgraph 图行为不变。
#[test]
fn empty_subgraph_only_lr_rl_keeps_empty_height_without_hint_overflow() {
    for kw in ["LR", "RL"] {
        let src = format!("flowchart {kw}\nsubgraph s\nend\n");
        let g = mermaid_graph(&src);
        assert_eq!(g.subgraphs.len(), 1, "{kw}: 解析应保留空 subgraph 结构");
        assert!(!g.is_empty(), "{kw}: 含 subgraph 的图仍非 is_empty（解析结构保留）");
        assert!(!g.has_drawable_content(), "{kw}: 仅空 subgraph 无节点/边 → 无绘制内容");
        let card_h = mermaid_card_height(&src);
        assert_eq!(
            card_h,
            mermaid_empty_height(),
            "{kw}: 仅空 subgraph 应按空图卡高（原 LR/RL 得 38px 无 placed）"
        );
        let hint_bottom = crate::paint::EMPTY_HINT_TOP + crate::paint::EMPTY_HINT_LINE_H;
        assert!(
            hint_bottom <= f32::from(card_h),
            "{kw}: 空图 hint 底 {hint_bottom} 不得越出卡高 {}",
            f32::from(card_h)
        );

        // 非空 subgraph 图行为不变：LR/RL 单层单节点 → 30 + 1*52 + 8 = 90。
        let non_empty = format!("flowchart {kw}\nsubgraph S[组]\nA-->B\nend\n");
        assert_eq!(
            mermaid_card_height(&non_empty),
            px(90.),
            "{kw}: 非空 subgraph 图卡高保持原行为"
        );
    }
}

/// 卡高不含窗口：与 `layout_flow` 几何一致（LR 固定纵向步距）。
#[test]
fn flow_layout_extents_match_card_height() {
    // 两层、每层 2 节点：TB 高 30+2*84+8=206；LR 高 30+2*52+8=142（max_row=2）。
    let tb = "flowchart TD\nA-->C\nB-->C";
    let lr = "flowchart LR\nA-->C\nB-->C";
    assert_eq!(mermaid_card_height(tb), px(206.));
    assert_eq!(mermaid_card_height(lr), px(142.));
}

/// 分类 accent 循环（纯函数）：普通节点按声明序循环 0..5；作者 classDef/style 显式
/// hex 着色节点不参与循环、映射 None；第 7 个普通节点回绕到 0。
#[test]
fn accent_idx_cycles_and_skips_author_colors() {
    let g = mermaid_graph("flowchart TD\nA-->B\nB-->C\nC-->D\nD-->E\nE-->F");
    let m = accent_idx_for(&g);
    for (id, want) in [("A", 0), ("B", 1), ("C", 2), ("D", 3), ("E", 4), ("F", 5)] {
        assert_eq!(m[id], Some(want), "节点 {id} 应循环到 accent {want}");
    }

    // 作者 classDef/style hex 节点不占循环位（None）；其后普通节点从 0 续起。
    let g2 = mermaid_graph(
        "flowchart TD\n\
         X[甲] --> Y[乙]\n\
         Z[丙] --> Y\n\
         classDef red fill:#f66\n\
         class X red\n\
         style Z stroke:#4488ff",
    );
    let m2 = accent_idx_for(&g2);
    assert_eq!(m2["X"], None, "classDef 填色 → 作者色不参与循环");
    assert_eq!(m2["Z"], None, "style 描边色 → 同样视为作者着色");
    assert_eq!(m2["Y"], Some(0), "作者色节点不占位，Y 从 0 起");

    // 第 7 个普通节点回绕到 0（0..5 后循环）。
    let g3 = mermaid_graph("flowchart TD\nA1-->A2\nA2-->A3\nA3-->A4\nA4-->A5\nA5-->A6\nA6-->A7");
    let m3 = accent_idx_for(&g3);
    assert_eq!(m3["A1"], Some(0));
    assert_eq!(m3["A7"], Some(0), "7 个普通节点回绕到 0");
}

/// `scale_mm_layout`：flowchart 整体等比缩放（x 绕中线、y 贴顶），paint 按 zoom 缩放字号。
#[test]
fn scale_layout_zooms_flow_geometries() {
    // 直接构造一个 mini flow 布局来验证变换（不依赖窗口）。
    let flow = MmFlowLayout {
        placed: vec![MmPlaced {
            id: "A".into(), label: "A".into(), shape: MmShape::Rect,
            x: 100., y: 20., w: 40., h: 30., fill: None, stroke: None, stroke_width: None, accent_idx: None, virtual_node: false,
        }],
        edges: vec![MmPolylineEdge {
            a: 0, b: 0, kind: MmEdgeKind::Arrow,
            points: vec![(0., 0.), (10., 10.)], smoothed: None, arrow_dir: (0., 1.), label: Some((5., 2.)), label_text: Some("x".into()),
        }],
        subgraphs: vec![MmSubgraphBox { title: "g".into(), x: 80., y: 10., w: 80., h: 60. }],
        content_w: 0., content_h: 0., zoom: 1.,
    };
    let mut layout = MmLayout::Flow(flow);
    scale_mm_layout(&mut layout, 2.0, 200.);
    match &layout {
        MmLayout::Flow(f) => {
            assert_eq!(f.zoom, 2.0);
            // x 绕 card 中线(100)缩放：100→100；y 贴顶：20→40；宽高×2。
            assert_eq!(f.placed[0].x, 100.);
            assert_eq!(f.placed[0].y, 40.);
            assert_eq!(f.placed[0].w, 80.);
            assert_eq!(f.placed[0].h, 60.);
            // 边点 (0,0)→x=100+(0-100)*2=-100，y=0*2=0。
            assert_eq!(f.edges[0].points[0].0, -100.);
            assert_eq!(f.edges[0].points[0].1, 0.);
            // 标签锚点 (5,2)→x=100+(5-100)*2=-90，y=4。
            assert_eq!(f.edges[0].label, Some((-90., 4.)));
            // 目标端箭头方向是**单位方向**（目标接触边垂直内法向），均匀缩放（x/y 同倍）+
            // 平移保角 ⇒ 原样保留；tip 落点 = 变换后的骨架末端（节点边缘接触点）。箭头
            // 方向不随缩放歪。
            assert_eq!(f.edges[0].arrow_dir, (0., 1.), "arrow_dir 不随缩放变换（保角）");
            assert_eq!(f.edges[0].points.last(), Some(&(-80., 20.)), "tip 落点=缩放后的骨架末端");
            // 箭头基部随缩放正确：paint 在 zoom z 下 `base = tip − ARROW_LEN_PX·z·arrow_dir`
            // （直边/肘边回缩）；弧线收短的基点在 scale_mm_layout 中随 smoothed 密点同式
            // 缩放，两处共用 `arrow_base` + `ARROW_LEN_PX` 严格重合。此处 z=2 → (−80,20)−18·(0,1)。
            let zoom_tip = *f.edges[0].points.last().unwrap();
            assert_eq!(
                arrow_base(zoom_tip, f.edges[0].arrow_dir, ARROW_LEN_PX * f.zoom),
                (-80., 2.),
                "缩放后箭头基部 = tip − ARROW_LEN_PX·zoom·arrow_dir"
            );
            assert_eq!(f.subgraphs[0].w, 160.);
        }
        _ => panic!("应为 Flow"),
    }
}

/// `scale_mm_layout`：NaN / ±Inf / ≤0 的 zoom 必须原样返回（不把坐标污染成 NaN/Inf）。
#[test]
fn scale_layout_ignores_non_finite_or_nonpositive_zoom() {
    let flow = MmFlowLayout {
        placed: vec![MmPlaced {
            id: "A".into(), label: "A".into(), shape: MmShape::Rect,
            x: 100., y: 20., w: 40., h: 30., fill: None, stroke: None, stroke_width: None, accent_idx: None, virtual_node: false,
        }],
        edges: vec![MmPolylineEdge {
            a: 0, b: 0, kind: MmEdgeKind::Arrow,
            points: vec![(0., 0.), (10., 10.)], smoothed: None, arrow_dir: (0., 1.), label: Some((5., 2.)), label_text: Some("x".into()),
        }],
        subgraphs: vec![MmSubgraphBox { title: "g".into(), x: 80., y: 10., w: 80., h: 60. }],
        content_w: 0., content_h: 0., zoom: 1.,
    };
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -2.0] {
        let mut layout = MmLayout::Flow(MmFlowLayout {
            placed: vec![MmPlaced {
                id: "A".into(), label: "A".into(), shape: MmShape::Rect,
                x: 100., y: 20., w: 40., h: 30., fill: None, stroke: None, stroke_width: None, accent_idx: None, virtual_node: false,
            }],
            edges: vec![MmPolylineEdge {
                a: 0, b: 0, kind: MmEdgeKind::Arrow,
                points: vec![(0., 0.), (10., 10.)], smoothed: None, arrow_dir: (0., 1.), label: Some((5., 2.)), label_text: Some("x".into()),
            }],
            subgraphs: vec![MmSubgraphBox { title: "g".into(), x: 80., y: 10., w: 80., h: 60. }],
            content_w: 0., content_h: 0., zoom: 1.,
        });
        scale_mm_layout(&mut layout, bad, 200.);
        match &layout {
            MmLayout::Flow(f) => {
                assert_eq!(f.zoom, 1.0, "非法 zoom {bad:?} 不应改 zoom");
                assert_eq!(f.placed[0].x, 100.);
                assert_eq!(f.placed[0].y, 20.);
                assert_eq!(f.placed[0].w, 40.);
                assert_eq!(f.placed[0].h, 30.);
                assert!(
                    f.edges[0].points.iter().all(|p| p.0.is_finite() && p.1.is_finite()),
                    "坐标不得被污染成 NaN/Inf（zoom={bad:?}）"
                );
            }
            _ => panic!("应为 Flow"),
        }
    }
    // 对照：合法 zoom=1（恒等）也不改坐标。
    let mut ident = layout_flow_clone(&flow);
    scale_mm_layout(&mut ident, 1.0, 200.);
    if let MmLayout::Flow(f) = &ident {
        assert_eq!(f.placed[0].x, 100.);
        assert_eq!(f.placed[0].y, 20.);
    }
}

fn layout_flow_clone(flow: &MmFlowLayout) -> MmLayout {
    MmLayout::Flow(MmFlowLayout {
        placed: flow.placed.clone(),
        edges: flow.edges.clone(),
        subgraphs: flow.subgraphs.clone(),
        content_w: flow.content_w,
        content_h: flow.content_h,
        zoom: flow.zoom,
    })
}

/// `bracket_labelled`：斜口前缀后的多字节标签按字符安全剥离，不得字节切片 panic。
#[test]
fn bracket_labelled_handles_multibyte_and_prefix_slashes() {
    let src = "flowchart TD\n\
        A[/中]\n\
        B[\\中]\n\
        C[/中文/]\n\
        D[/é]\n";
    let g = mermaid_graph(src);
    assert_eq!(t_nodes(&g, "A").label, "中");
    assert_eq!(t_nodes(&g, "B").label, "中");
    assert_eq!(t_nodes(&g, "C").label, "中文");
    assert_eq!(t_nodes(&g, "C").shape, MmShape::Parallelogram);
    assert_eq!(t_nodes(&g, "D").label, "é");
}

/// 统一 fence-aware 扫描：`()` / `|…|` / `([ ])` 内的箭头与 `&` 都是标签文本，不是分隔 op。
#[test]
fn fence_aware_scans_handle_paren_pipe_and_stadium() {
    // 圆括号标签内的 `-->` 不算边。
    let g = mermaid_graph("flowchart TD\nA(开始 --> 处理) --> B");
    let a = t_nodes(&g, "A");
    assert_eq!(a.label, "开始 --> 处理");
    assert_eq!(a.shape, MmShape::Round);
    assert_eq!(g.edges.len(), 1);
    assert_eq!((g.edges[0].from.as_str(), g.edges[0].to.as_str()), ("A", "B"));

    // 管道边标签内的 `&` 不拆并行链路。
    let g2 = mermaid_graph("flowchart TD\nA -->|x & y| B");
    assert_eq!(g2.edges.len(), 1);
    assert_eq!((g2.edges[0].from.as_str(), g2.edges[0].to.as_str()), ("A", "B"));
    assert_eq!(g2.edges[0].label.as_deref(), Some("x & y"));

    // 跑道形 `([ … ])` 标签内的 `&` 不拆并行链路。
    let g3 = mermaid_graph("flowchart TD\nA([a & b]) --> C");
    let a3 = t_nodes(&g3, "A");
    assert_eq!(a3.label, "a & b");
    assert_eq!(a3.shape, MmShape::Stadium);
    assert_eq!(g3.edges.len(), 1);
    assert_eq!((g3.edges[0].from.as_str(), g3.edges[0].to.as_str()), ("A", "C"));
}

/// 序列关键字词边界：`elsewhere` 不算 `else`；`asset`/`asana` 不被 `as` 前缀吞；
/// 先消息后显式 `participant … as …` 必须更新标签（upsert）且保持首见顺序。
#[test]
fn sequence_keyword_boundaries_participant_as_and_upsert() {
    // `elsewhere` 不被当成 else 片段行。
    let seq = mermaid_seq("sequenceDiagram\nA->>B: hi\nalt x\nelsewhere\nA->>B: y\nend\n");
    assert_eq!(seq.messages.len(), 2);
    assert!(!seq.rows.iter().any(|r| matches!(r, MmSeqRow::FragElse(_))), "elsewhere 不应产出 FragElse");
    assert_eq!(seq.fragments.len(), 1);
    assert!(seq.fragments[0].else_titles.is_empty());

    // `asset`/`asana` 保持为 id（无别名）；`as Alice` 正常取别名。
    let seq2 = mermaid_seq(
        "sequenceDiagram\n\
         participant A asset\n\
         participant B asana\n\
         participant C as Alice\n",
    );
    let lab = |id: &str| seq2.participants.iter().find(|p| p.id == id).unwrap().label.clone();
    assert_eq!(lab("A"), "A", "`asset` 不得被 `as` 前缀截断成 `set`");
    assert_eq!(lab("B"), "B", "`asana` 不得被 `as` 前缀截断成 `ana`");
    assert_eq!(lab("C"), "Alice", "`as Alice` 正常解析别名");

    // 先消息后 participant 声明：更新已有参与者标签，不重复插入、不改顺序。
    let seq3 = mermaid_seq("sequenceDiagram\nA->>B: hi\nparticipant A as Alice\n");
    let a = seq3.participants.iter().find(|p| p.id == "A").unwrap();
    assert_eq!(a.label, "Alice", "后到 participant 声明应更新已有标签");
    assert_eq!(seq3.participants.len(), 2, "不得重复添加参与者");
    assert_eq!(seq3.participants.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["A", "B"]);

    // actor 后到声明同样 upsert 标志与标签。
    let seq4 = mermaid_seq("sequenceDiagram\nA->>B: hi\nactor A as 用户\n");
    let a4 = seq4.participants.iter().find(|p| p.id == "A").unwrap();
    assert_eq!(a4.label, "用户");
    assert!(a4.is_actor);
    assert_eq!(seq4.participants.iter().filter(|p| p.id == "A").count(), 1);
}

/// 围栏扫描稳健性反例：未配对 `(` 不锁死整行、孤立 `|` 不吞箭头、引号支持 `\"` 转义、
/// 词内撇号（`Don't`）不打开引号、非对称 `>…]` 标签纳入围栏。
#[test]
fn fence_scanner_handles_unbalanced_quotes_pipes_and_asymmetric_labels() {
    // 未配对 `(` 由外层 `]` 清理（`A[Step (init] --> B` 仍解析出边）。
    let g = mermaid_graph("flowchart TD\nA[Step (init] --> B");
    assert_eq!(t_nodes(&g, "A").label, "Step (init", "外闭合 `]` 清理未配 `(` 后保留标签");
    assert_eq!(g.edges.len(), 1);
    assert_eq!((g.edges[0].from.as_str(), g.edges[0].to.as_str()), ("A", "B"));

    // `A>text (x] --> B`：非对称标签内未配对 `(` 被 `]` 清理，箭头不被吞。
    let g1 = mermaid_graph("flowchart TD\nA>text (x] --> B");
    let a1 = t_nodes(&g1, "A");
    assert_eq!(a1.shape, MmShape::Asymmetric);
    assert_eq!(a1.label, "text (x");
    assert_eq!(g1.edges.len(), 1, "非对称标签内未配 `(` 不应吞掉箭头");
    assert_eq!((g1.edges[0].from.as_str(), g1.edges[0].to.as_str()), ("A", "B"));

    // 孤立 `|` 不成围栏（无配对管道）→ `-->` 仍被识别为边，标签保留 `x | y`。
    let g2 = mermaid_graph("flowchart TD\nA -- x | y --> B");
    assert_eq!(g2.edges.len(), 1, "孤立 `|` 不得吞掉 `-->`");
    assert_eq!((g2.edges[0].from.as_str(), g2.edges[0].to.as_str()), ("A", "B"));
    assert_eq!(g2.edges[0].label.as_deref(), Some("x | y"));

    // 引号内 `\"` 转义：内嵌 `-->` 留在标签里，外层 `-->` 才成边。
    let g3 = mermaid_graph("flowchart TD\nA -- \"a \\\" --> b\" --> B");
    assert_eq!(g3.edges.len(), 1, "转义引号内的 `-->` 不应成边");
    assert_eq!((g3.edges[0].from.as_str(), g3.edges[0].to.as_str()), ("A", "B"));
    assert_eq!(g3.edges[0].label.as_deref(), Some("\"a \\\" --> b\""));

    // 词内撇号（Don't）不得当引号起点。
    let g4 = mermaid_graph("flowchart TD\nA[Don't] --> B");
    assert_eq!(t_nodes(&g4, "A").label, "Don't", "词内撇号保留在标签中");
    assert_eq!(g4.edges.len(), 1, "Don't 不得锁死引号吞掉边");
    assert_eq!((g4.edges[0].from.as_str(), g4.edges[0].to.as_str()), ("A", "B"));

    // 非对称 `>…]` 标签内的 `-->` 不算边，外层 `-->` 才是边。
    let g5 = mermaid_graph("flowchart TD\nA>开始 --> 处理] --> B");
    let a5 = t_nodes(&g5, "A");
    assert_eq!(a5.shape, MmShape::Asymmetric);
    assert_eq!(a5.label, "开始 --> 处理", "非对称标签内的箭头文本应保留");
    assert_eq!(g5.edges.len(), 1, "非对称标签内箭头不应拆边");
    assert_eq!((g5.edges[0].from.as_str(), g5.edges[0].to.as_str()), ("A", "B"));
}

/// FenceState 开启条件反例：标签中间 `>` 未成对不开 Asym、未配对 `(` 不开 Paren、
/// 转义 `\|` 不开管道围栏，均不得吞掉后续 `-->`。
#[test]
fn fence_state_ignores_mid_label_gt_unpaired_paren_and_escaped_pipe() {
    // `>` 在边标签中间且无配对 `]`：不得误开 Asym 吞箭头。
    let g = mermaid_graph("flowchart TD\nA -- x>0 --> B");
    assert_eq!(g.edges.len(), 1, "标签中间 `>` 不应吞掉箭头");
    assert_eq!((g.edges[0].from.as_str(), g.edges[0].to.as_str()), ("A", "B"));
    assert_eq!(g.edges[0].label.as_deref(), Some("x>0"));

    // 未配对 `(` 不开启 Paren 围栏。
    let g2 = mermaid_graph("flowchart TD\nA -- f(x --> B");
    assert_eq!(g2.edges.len(), 1, "未配对 `(` 不应吞掉箭头");
    assert_eq!((g2.edges[0].from.as_str(), g2.edges[0].to.as_str()), ("A", "B"));
    assert_eq!(g2.edges[0].label.as_deref(), Some("f(x"));

    // 转义 `\|` 不开启管道围栏（行尾 `| z` 提供后续 `|` 也不得被误当闭合）。
    let g3 = mermaid_graph("flowchart TD\nA -- x \\| y --> B | z");
    assert_eq!(g3.edges.len(), 1, "转义 `\\|` 不应开启管道吞掉箭头");
    assert_eq!(g3.edges[0].from, "A");
    assert_eq!(g3.edges[0].label.as_deref(), Some("x \\| y"));
    assert!(g3.edges[0].to.starts_with('B'));
}

/// 引号启停配对/词边界：未配对引号或非 ASCII 词内撇号不得丢标签。
#[test]
fn unpaired_or_word_embedded_quotes_do_not_drop_labels() {
    let g = mermaid_graph("flowchart TD\nA[5\"]");
    assert_eq!(t_nodes(&g, "A").label, "5\"");
    let g2 = mermaid_graph("flowchart TD\nA[中'x]");
    assert_eq!(t_nodes(&g2, "A").label, "中'x");
    // 带边时未配对引号同样不得锁死围栏吞掉 `-->`。
    let g3 = mermaid_graph("flowchart TD\nA[5\"] --> B");
    assert_eq!(t_nodes(&g3, "A").label, "5\"");
    assert_eq!(g3.edges.len(), 1);
    assert_eq!((g3.edges[0].from.as_str(), g3.edges[0].to.as_str()), ("A", "B"));
    let g4 = mermaid_graph("flowchart TD\nA[中'x] --> B");
    assert_eq!(t_nodes(&g4, "A").label, "中'x");
    assert_eq!(g4.edges.len(), 1);
    assert_eq!((g4.edges[0].from.as_str(), g4.edges[0].to.as_str()), ("A", "B"));
    // 明确配对的引号（含 `\"` 转义）语义保持。
    let g5 = mermaid_graph("flowchart TD\nA(\"a) b\") --> B");
    assert_eq!(t_nodes(&g5, "A").label, "\"a) b\"");
    assert_eq!(g5.edges.len(), 1);
}

/// `mm_node` 嵌套括号标签：深度/引号感知配对闭符，不截断到第一个闭符。
#[test]
fn nested_bracket_labels_are_not_truncated() {
    let g = mermaid_graph("flowchart TD\nA(foo (bar) --> baz) --> B");
    let a = t_nodes(&g, "A");
    assert_eq!(a.shape, MmShape::Round);
    assert_eq!(a.label, "foo (bar) --> baz");
    assert_eq!(g.edges.len(), 1);
    assert_eq!((g.edges[0].from.as_str(), g.edges[0].to.as_str()), ("A", "B"));

    let g2 = mermaid_graph("flowchart TD\nA[a [b] c] --> B");
    let a2 = t_nodes(&g2, "A");
    assert_eq!(a2.shape, MmShape::Rect);
    assert_eq!(a2.label, "a [b] c");
    assert_eq!(g2.edges.len(), 1);
    assert_eq!((g2.edges[0].from.as_str(), g2.edges[0].to.as_str()), ("A", "B"));

    let g3 = mermaid_graph("flowchart TD\nA{a {b} c} --> B");
    let a3 = t_nodes(&g3, "A");
    assert_eq!(a3.shape, MmShape::Diamond);
    assert_eq!(a3.label, "a {b} c");
    assert_eq!(g3.edges.len(), 1);
    assert_eq!((g3.edges[0].from.as_str(), g3.edges[0].to.as_str()), ("A", "B"));

    // 引号内的闭符同样不截断标签。
    let g4 = mermaid_graph("flowchart TD\nA(\"a) b\") --> B");
    assert_eq!(t_nodes(&g4, "A").label, "\"a) b\"");
    assert_eq!(g4.edges.len(), 1);
}

/// participant/actor 裸声明不覆盖已有显式别名：保留旧 label、仅更新 actor 标志。
#[test]
fn bare_participant_declaration_preserves_existing_alias() {
    let seq = mermaid_seq("sequenceDiagram\nparticipant A as Alice\nparticipant A\n");
    let a = seq.participants.iter().find(|p| p.id == "A").unwrap();
    assert_eq!(a.label, "Alice", "裸 participant 声明不得把别名重置为 id");
    assert_eq!(seq.participants.len(), 1);

    let seq2 = mermaid_seq("sequenceDiagram\nparticipant A as Alice\nactor A\n");
    let a2 = seq2.participants.iter().find(|p| p.id == "A").unwrap();
    assert_eq!(a2.label, "Alice", "裸 actor 声明保留旧别名");
    assert!(a2.is_actor, "裸 actor 声明应更新 actor 标志");

    // 隐式消息引用不改变既有 actor 标志/别名。
    let seq3 = mermaid_seq("sequenceDiagram\nactor A as 甲\nA->>B: hi\n");
    let a3 = seq3.participants.iter().find(|p| p.id == "A").unwrap();
    assert_eq!(a3.label, "甲", "隐式消息引用不得覆盖显式别名");
    assert!(a3.is_actor, "隐式消息引用不得把 actor 降回 participant");
    let b3 = seq3.participants.iter().find(|p| p.id == "B").unwrap();
    assert!(!b3.is_actor);

    // 显式后到 participant 声明更新标签与 actor 标志，不重复插入。
    let seq4 = mermaid_seq("sequenceDiagram\nactor A as 甲\nparticipant A as 乙\n");
    let a4 = seq4.participants.iter().find(|p| p.id == "A").unwrap();
    assert_eq!(a4.label, "乙");
    assert!(!a4.is_actor);
    assert_eq!(seq4.participants.iter().filter(|p| p.id == "A").count(), 1);
}

/// subgraph 数量/嵌套深度上限即时拒收；上限内的高复杂度输入（16 层嵌套 × 1000 节点 ×
/// ~4000 边）成员登记 O(1)，不得出现 O(N²) 线性查重挂死。
#[test]
fn subgraph_limits_and_membership_complexity() {
    // 20k 个 `subgraph s` 在 256KiB 源码上限内：应即时拒收为空图（旧实现 ~1e10 比较）。
    let many = format!("flowchart TD\n{}", "subgraph s\n".repeat(20_000));
    assert!(many.len() <= crate::parse::MAX_MM_SOURCE_BYTES);
    let g = mermaid_graph(&many);
    assert!(g.is_empty(), "超 subgraph 数量上限应拒收为空图");
    assert!(g.subgraphs.is_empty(), "超 subgraph 数量上限不得残留 subgraph");
    assert!(g.nodes.is_empty() && g.edges.is_empty(), "超 subgraph 数量上限不得残留节点/边");

    // 超最大嵌套深度即时拒收。
    let deep = format!(
        "flowchart TD\n{}A-->B\n",
        "subgraph s\n".repeat(crate::parse::MAX_MM_SUBGRAPH_DEPTH + 1)
    );
    let g_deep = mermaid_graph(&deep);
    assert!(g_deep.is_empty(), "超最大嵌套深度应拒收为空图");
    assert!(g_deep.subgraphs.is_empty(), "超最大嵌套深度不得残留 subgraph");

    // `is_empty` 覆盖 subgraphs：仅含空 subgraph 的图不算空图。
    let sg_only = mermaid_graph("flowchart TD\nsubgraph s\nend\n");
    assert_eq!(sg_only.subgraphs.len(), 1);
    assert!(!sg_only.is_empty(), "含 subgraph 的图不应被判为空");

    // 上限内高复杂度：16 层嵌套 subgraph + 1000 节点 + 3999 边；成员集合 O(1) 查重。
    let mut src = String::from("flowchart TD\n");
    let depth = crate::parse::MAX_MM_SUBGRAPH_DEPTH;
    for i in 0..depth {
        src.push_str(&format!("subgraph s{i}\n"));
    }
    for i in 0..999 {
        src.push_str(&format!("N{i} --> N{}\n", i + 1));
    }
    for _ in 0..3000 {
        src.push_str("N0 --> N1\n");
    }
    for _ in 0..depth {
        src.push_str("end\n");
    }
    assert!(src.len() <= crate::parse::MAX_MM_SOURCE_BYTES);
    let start = std::time::Instant::now();
    let g_hi = mermaid_graph(&src);
    let elapsed = start.elapsed();
    assert_eq!(g_hi.nodes.len(), 1000);
    assert_eq!(g_hi.edges.len(), 3999);
    assert_eq!(g_hi.subgraphs.len(), depth);
    assert!(g_hi.subgraphs.iter().all(|sg| sg.nodes.len() == 1000), "每层 subgraph 成员各 1000 无重复");
    assert!(elapsed.as_secs_f64() < 2.0, "上限内高复杂度解析应快速完成：{elapsed:?}");
}

/// 源码字节 / 节点数 / 边数超上限一律安全拒收（空图），不 panic/OOM。
#[test]
fn oversized_source_nodes_and_edges_are_rejected_safely() {
    let huge = format!("flowchart TD\n{}", "A-->B\n".repeat(100_000));
    assert!(huge.len() > crate::parse::MAX_MM_SOURCE_BYTES);
    let g = mermaid_graph(&huge);
    assert!(g.nodes.is_empty() && g.edges.is_empty(), "超源码字节上限应拒收为空图");
    assert_eq!(mermaid_card_height(&huge), px(140.));
    let seq = mermaid_seq(&huge);
    assert!(seq.participants.is_empty(), "超源码字节上限序列图应拒收为空");

    // 节点数超上限。
    let mut node_src = String::from("flowchart TD\n");
    for i in 0..(crate::parse::MAX_MM_NODES + 20) {
        node_src.push_str(&format!("N{i}\n"));
    }
    let g2 = mermaid_graph(&node_src);
    assert!(g2.nodes.is_empty() && g2.edges.is_empty(), "超节点上限应拒收为空图");

    // 边数超上限（复用同两节点，隔离边上限）。
    let edge_src = format!("flowchart TD\n{}", "A --> B\n".repeat(crate::parse::MAX_MM_EDGES + 10));
    let g3 = mermaid_graph(&edge_src);
    assert!(g3.nodes.is_empty() && g3.edges.is_empty(), "超边数上限应拒收为空图");
}
