use super::*;
use crate::svg_preview::{declared_size, fits_preview, sanitize_svg};

fn assert_valid_svg(rendered: &RenderedDiagram) {
    assert!(
        rendered
            .svg
            .starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""),
        "missing svg root: {}",
        &rendered.svg[..rendered.svg.len().min(120)]
    );
    assert!(rendered.svg.trim_end().ends_with("</svg>"));
    assert!(rendered.width > 0.0 && rendered.width <= MAX_SVG_DIM);
    assert!(rendered.height > 0.0 && rendered.height <= MAX_SVG_DIM);
    assert!(
        declared_size(&rendered.svg).is_some(),
        "declared_size failed for rendered SVG"
    );
    assert!(
        fits_preview(&rendered.svg, 2.0),
        "rendered SVG ({}x{}) exceeds fits_preview at 2x",
        rendered.width,
        rendered.height
    );
    // Must already be completely clean with no scripts, foreignObject, event
    // handlers, or non-finite coordinates.
    assert_eq!(sanitize_svg(&rendered.svg), rendered.svg);
    assert!(!rendered.svg.contains("<script"));
    assert!(!rendered.svg.contains("<foreignObject"));
    // Check every double-quoted attribute value for non-finite numeric tokens
    // without false-failing on prose labels like "Next info".
    for attr_val in rendered.svg.split('"').skip(1).step_by(2) {
        for tok in attr_val.split(|c: char| c.is_whitespace() || c == ',') {
            assert!(
                !matches!(tok, "NaN" | "inf" | "-inf"),
                "SVG attribute contains non-finite coordinate {tok:?} in {attr_val:?}"
            );
        }
    }
}

#[test]
fn flowchart_directions_shapes_edges_and_subgraphs() {
    let theme = MermaidTheme::default();
    let src = r#"
flowchart TD
    subgraph backend [Backend Services]
        API([API Gateway]) --> Auth{Valid Token?}
        Auth -->|Yes| DB[(Postgres)]
        Auth -.->|No| Err((401))
        DB ==> Cache[[Redis]]
    end
    Client>Browser] -- HTTPS --> API
    Cache --- Metrics{{Prometheus}}
    Metrics <--> Alerts(((Pager)))
    A[/Input/] --o B[\Output\]
    C[/Trap\] --x D[\InvTrap/]
    E & F --> G; G --> H(Rounded)
    classDef hi fill:#3b82f6,stroke:#1d4ed8,color:#ffffff
    class API hi
    style DB fill:#10b981
"#;
    let rendered = render(src, &theme).expect("flowchart should render");
    assert_eq!(rendered.kind, DiagramKind::Flowchart);
    assert_valid_svg(&rendered);
    for expected in [
        "Backend Services",
        "API Gateway",
        "Valid Token?",
        "Postgres",
        "401",
        "Redis",
        "HTTPS",
        "Prometheus",
        "Rounded",
        "#3b82f6",
        "#10b981",
    ] {
        assert!(
            rendered.svg.contains(expected),
            "expected SVG to contain {expected:?}"
        );
    }

    // LR vs TD aspect ratio for a linear chain.
    let chain = "A[Start] --> B[Middle] --> C[Next] --> D[End]";
    let td = render(&format!("graph TD\n{chain}"), &theme).unwrap();
    let lr = render(&format!("graph LR\n{chain}"), &theme).unwrap();
    let bt = render(&format!("flowchart BT\n{chain}"), &theme).unwrap();
    let rl = render(&format!("flowchart RL\n{chain}"), &theme).unwrap();
    assert_valid_svg(&td);
    assert_valid_svg(&lr);
    assert_valid_svg(&bt);
    assert_valid_svg(&rl);
    assert!(
        lr.width > td.width && td.height > lr.height,
        "LR ({}x{}) should be wider and shorter than TD ({}x{})",
        lr.width,
        lr.height,
        td.width,
        td.height
    );
}

#[test]
fn flowchart_cycles_and_self_loops_terminate() {
    let theme = MermaidTheme::default();
    let src = r#"
flowchart LR
    A --> B
    B --> C
    C --> A
    B --> B
"#;
    let rendered = render(src, &theme).expect("cyclic graph should render");
    assert_eq!(rendered.kind, DiagramKind::Flowchart);
    assert_valid_svg(&rendered);
}

#[test]
fn sequence_diagram_renders_participants_actors_notes_and_blocks() {
    let theme = MermaidTheme::default();
    let src = r#"
sequenceDiagram
    title Login Flow
    autonumber
    actor User
    participant App as Web App
    participant Auth as Auth Service
    User->>+App: Submit credentials
    Note right of User: TLS 1.3
    App->>+Auth: POST /login
    alt valid
        Auth-->>-App: 200 OK (JWT)
        App->>App: Store session
        App-->>-User: Redirect /home
    else invalid
        Auth--xApp: 401 Unauthorized
    end
    Note over App,Auth: Audit logged
    loop Heartbeat
        App-)Auth: ping
    end
"#;
    let rendered = render(src, &theme).expect("sequenceDiagram should render");
    assert_eq!(rendered.kind, DiagramKind::Sequence);
    assert_valid_svg(&rendered);
    for expected in [
        "Login Flow",
        "User",
        "Web App",
        "Auth Service",
        "1. Submit credentials",
        "TLS 1.3",
        "alt",
        "[valid]",
        "[invalid]",
        "Audit logged",
        "loop",
    ] {
        assert!(
            rendered.svg.contains(expected),
            "expected sequence SVG to contain {expected:?}"
        );
    }
}

#[test]
fn state_diagram_v1_and_v2_render_composites_and_pseudostates() {
    let theme = MermaidTheme::default();
    let src = r#"
stateDiagram-v2
    direction LR
    [*] --> Idle
    state "Active Session" as Active {
        [*] --> Running
        Running --> Paused : pause
        Paused --> Running : resume
    }
    Idle --> Active : start
    Active --> Done : finish
    Done --> [*]
    Idle : Waiting for input
    state Check <<choice>>
    Done --> Check
"#;
    let rendered = render(src, &theme).expect("stateDiagram-v2 should render");
    assert_eq!(rendered.kind, DiagramKind::State);
    assert_valid_svg(&rendered);
    for expected in [
        "Idle",
        "Active Session",
        "Running",
        "Paused",
        "Waiting for input",
        "pause",
    ] {
        assert!(
            rendered.svg.contains(expected),
            "expected state SVG to contain {expected:?}"
        );
    }

    let v1 = render("stateDiagram\n[*] --> Ready\nReady --> [*]", &theme).unwrap();
    assert_eq!(v1.kind, DiagramKind::State);
    assert_valid_svg(&v1);
}

#[test]
fn class_diagram_renders_compartments_generics_and_relationships() {
    let theme = MermaidTheme::default();
    let src = r#"
classDiagram
    namespace Core {
        class Animal {
            <<abstract>>
            +String name
            #int age
            +speak() void
        }
        class Dog {
            +String breed
            +fetch(List~String~ items) bool
        }
    }
    Animal <|-- Dog : inherits
    Owner "1" *-- "0..*" Dog : owns
    Dog ..> Toy : plays with
"#;
    let rendered = render(src, &theme).expect("classDiagram should render");
    assert_eq!(rendered.kind, DiagramKind::Class);
    assert_valid_svg(&rendered);
    for expected in [
        "Core",
        "Animal",
        "&lt;&lt;abstract&gt;&gt;",
        "+String name",
        "+speak() void",
        "Dog",
        "+fetch(List&lt;String&gt; items) bool",
        "inherits",
        "0..*",
    ] {
        assert!(
            rendered.svg.contains(expected),
            "expected class SVG to contain {expected:?}"
        );
    }
}

#[test]
fn er_diagram_renders_entities_attributes_and_crows_foot() {
    let theme = MermaidTheme::default();
    let src = r#"
erDiagram
    CUSTOMER ||--o{ ORDER : places
    ORDER ||--|{ LINE_ITEM : contains
    CUSTOMER {
        uuid id PK
        string email UK "unique login"
        string name
    }
    ORDER {
        uuid id PK
        uuid customer_id FK
    }
"#;
    let rendered = render(src, &theme).expect("erDiagram should render");
    assert_eq!(rendered.kind, DiagramKind::Er);
    assert_valid_svg(&rendered);
    for expected in [
        "CUSTOMER",
        "ORDER",
        "LINE_ITEM",
        "places",
        "contains",
        "email",
        "PK",
        "FK",
        "UK",
    ] {
        assert!(
            rendered.svg.contains(expected),
            "expected ER SVG to contain {expected:?}"
        );
    }
}

#[test]
fn pie_chart_renders_single_and_multiple_slices() {
    let theme = MermaidTheme::default();
    let src = r#"
pie showData
    title Language Share
    "Rust" : 65
    "TypeScript" : 25
    "Shell" : 10
"#;
    let rendered = render(src, &theme).expect("pie chart should render");
    assert_eq!(rendered.kind, DiagramKind::Pie);
    assert_valid_svg(&rendered);
    for expected in [
        "Language Share",
        "Rust (65 · 65%)",
        "TypeScript (25 · 25%)",
        "65%",
    ] {
        assert!(rendered.svg.contains(expected), "missing {expected:?}");
    }

    // Single slice 100% edge case.
    let single = render("pie\n\"Only\" : 42", &theme).unwrap();
    assert_valid_svg(&single);
    assert!(single.svg.contains("100%"));

    // No positive slices -> error fallback.
    assert!(matches!(
        render("pie\n\"Zero\" : 0", &theme),
        Err(MermaidError::ParseError(_))
    ));
}

#[test]
fn gantt_chart_renders_sections_dependencies_and_milestones() {
    let theme = MermaidTheme::default();
    let src = r#"
gantt
    title Release Schedule
    dateFormat YYYY-MM-DD
    section Design
        Spec           :done, spec, 2026-01-01, 5d
        Review         :active, after spec, 3d
    section Build
        Implementation :crit, impl, after spec, 2w
        Ship           :milestone, after impl, 0d
"#;
    let rendered = render(src, &theme).expect("gantt should render");
    assert_eq!(rendered.kind, DiagramKind::Gantt);
    assert_valid_svg(&rendered);
    for expected in [
        "Release Schedule",
        "Design",
        "Build",
        "Spec",
        "Implementation",
        "Ship",
    ] {
        assert!(rendered.svg.contains(expected), "missing {expected:?}");
    }
}

#[test]
fn strips_frontmatter_directives_and_escapes_xml_injection() {
    let theme = MermaidTheme::default();
    let src = r#"---
title: Ignored frontmatter
---
%%{init: {'theme': 'dark'}}%%
%% leading comment
flowchart TD
    A["<script>alert(1)</script> & \"quotes\""] --> B["Line 1<br/>Line 2"]
    style A fill:url(javascript:alert(1)),stroke:#ff0000
"#;
    let rendered = render(src, &theme).expect("should render safely");
    assert_valid_svg(&rendered);
    assert!(rendered
        .svg
        .contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(rendered.svg.contains("Line 1"));
    assert!(rendered.svg.contains("Line 2"));
    assert!(!rendered.svg.contains("javascript:"));
    assert!(rendered.svg.contains("#ff0000"));
}

#[test]
fn theme_colors_follow_dark_and_light_builtin_themes() {
    let dark = MermaidTheme::from_theme(&crate::theme::builtin_theme("tokyo-night").unwrap());
    let light = MermaidTheme::from_theme(&crate::theme::builtin_theme("catppuccin-latte").unwrap());
    assert!(!dark.is_light);
    assert!(light.is_light);
    assert_ne!(dark, light);

    let src = "flowchart LR\nA[Start] --> B[End]";
    let svg_dark = render(src, &dark).unwrap();
    let svg_light = render(src, &light).unwrap();
    assert!(svg_dark.svg.contains(&dark.bg));
    assert!(svg_dark.svg.contains(&dark.fg));
    assert!(svg_light.svg.contains(&light.bg));
    assert!(svg_light.svg.contains(&light.fg));
    assert_ne!(svg_dark.svg, svg_light.svg);

    // Every built-in theme produces valid SVG.
    for name in crate::theme::builtin_theme_names() {
        let resolved = crate::theme::builtin_theme(name).unwrap();
        let mt = MermaidTheme::from_theme(&resolved);
        let out = render("pie\n\"A\" : 1\n\"B\" : 2", &mt).unwrap();
        assert_valid_svg(&out);
    }
}

#[test]
fn error_fallback_and_safety_limits() {
    let theme = MermaidTheme::default();

    // Empty / comment-only
    assert_eq!(
        render("   \n%% only a comment\n", &theme),
        Err(MermaidError::Empty)
    );

    // Unsupported diagram type
    assert_eq!(
        render("sankey-beta\nA,B,10", &theme),
        Err(MermaidError::UnsupportedDiagram("sankey-beta".into()))
    );

    // Oversized bytes
    let huge = format!("flowchart TD\n{}", "A --> B\n".repeat(MAX_SOURCE_BYTES / 6));
    assert_eq!(render(&huge, &theme), Err(MermaidError::TooLarge));

    // Too many lines
    let many_lines = format!("flowchart TD\n{}", "%% c\n".repeat(MAX_LINES + 5));
    assert_eq!(render(&many_lines, &theme), Err(MermaidError::TooLarge));

    // Too many nodes
    let mut many_nodes = String::from("flowchart TD\n");
    for i in 0..=MAX_NODES {
        many_nodes.push_str(&format!("N{i}[Node {i}]\n"));
    }
    assert!(matches!(
        render(&many_nodes, &theme),
        Err(MermaidError::TooComplex(_))
    ));

    // Too many edges
    let mut many_edges = String::from("flowchart TD\n");
    for i in 0..=MAX_EDGES {
        many_edges.push_str(&format!("A{} --> B{}\n", i % 20, (i + 1) % 20));
    }
    assert!(matches!(
        render(&many_edges, &theme),
        Err(MermaidError::TooComplex(_))
    ));

    // Too many sequence participants
    let mut many_parts = String::from("sequenceDiagram\n");
    for i in 0..=MAX_PARTICIPANTS {
        many_parts.push_str(&format!("participant P{i}\n"));
    }
    assert!(matches!(
        render(&many_parts, &theme),
        Err(MermaidError::TooComplex(_))
    ));

    // Too many pie slices
    let mut many_slices = String::from("pie\n");
    for i in 0..=MAX_SLICES {
        many_slices.push_str(&format!("\"S{i}\" : 1\n"));
    }
    assert!(matches!(
        render(&many_slices, &theme),
        Err(MermaidError::TooComplex(_))
    ));

    // Too many Gantt tasks
    let mut many_tasks = String::from("gantt\nsection S\n");
    for i in 0..=MAX_TASKS {
        many_tasks.push_str(&format!("Task {i} : 1d\n"));
    }
    assert!(matches!(
        render(&many_tasks, &theme),
        Err(MermaidError::TooComplex(_))
    ));
}

#[test]
fn multibyte_utf8_across_all_diagram_types_never_panics() {
    let theme = MermaidTheme::default();

    // Unsupported header starting with multibyte UTF-8 (CJK / emoji).
    assert!(matches!(
        render("🚀流程图\nA --> B", &theme),
        Err(MermaidError::UnsupportedDiagram(_))
    ));
    assert!(matches!(
        render("日本語ダイアグラム\nA --> B", &theme),
        Err(MermaidError::UnsupportedDiagram(_))
    ));

    // Flowchart with CJK/emoji IDs, labels, and subgraphs.
    let fc = render(
        "flowchart BT\nsubgraph 组 [🚀服务组]\n  节点A[開始] -->|完了| 节点B[終了]\nend",
        &theme,
    )
    .unwrap();
    assert_valid_svg(&fc);
    assert!(fc.svg.contains("🚀服务组"));
    assert!(fc.svg.contains("開始"));

    // Sequence with CJK/emoji participants, notes, and messages.
    let seq = render(
        "sequenceDiagram\nparticipant 客 as クライアント\nparticipant 鯖 as 🚀サーバー\n客->>鯖: こんにちは\nNote over 客,鯖: とても長い日本語のノートメッセージです",
        &theme,
    )
    .unwrap();
    assert_valid_svg(&seq);
    assert!(seq.svg.contains("クライアント"));

    // State with CJK/emoji state names.
    let st = render(
        "stateDiagram-v2\n[*] --> 待機\n待機 --> 実行中 : 開始\n実行中 --> [*]",
        &theme,
    )
    .unwrap();
    assert_valid_svg(&st);
    assert!(st.svg.contains("待機"));

    // Class with CJK/emoji names and nested generics.
    let cls = render(
        "classDiagram\nclass ユーザー {\n  +Map~String, List~Int~~ 履歴\n  ~int 内部\n}\nユーザー --> データ",
        &theme,
    )
    .unwrap();
    assert_valid_svg(&cls);
    assert!(cls.svg.contains("Map&lt;String, List&lt;Int&gt;&gt;"));
    assert!(cls.svg.contains("~int 内部"));

    // ER with multibyte characters adjacent to `--` / `..` (formerly panicking on char boundary).
    let er = render(
        "erDiagram\n顧客 ||--o{ 注文 : 発注\n日本語--テスト\n注文 { string 名前 PK }",
        &theme,
    )
    .unwrap();
    assert_valid_svg(&er);
    assert!(er.svg.contains("顧客"));

    // Pie with CJK/emoji labels.
    let p = render(
        "pie\ntitle 言語シェア\n\"🦀 Rust\" : 70\n\"日本語\" : 30",
        &theme,
    )
    .unwrap();
    assert_valid_svg(&p);
    assert!(p.svg.contains("🦀 Rust"));

    // Gantt with CJK/emoji task names and multibyte metadata tokens.
    let g = render(
        "gantt\ntitle 予定表\nsection 設計\n仕様書 : 2026-01-01, 5d\n確認🚀 : 3日",
        &theme,
    )
    .unwrap();
    assert_valid_svg(&g);
    assert!(g.svg.contains("予定表"));
}

#[test]
fn gantt_handles_huge_durations_overflow_milestones_and_multiyear_spans() {
    let theme = MermaidTheme::default();

    // Huge durations and overflow must return Err(TooComplex), never panic or produce NaN/inf.
    for huge in [
        "gantt\nsection S\nA : 2026-01-01, 1e15d",
        "gantt\nsection S\nA : 2026-01-01, 100000000d",
        "gantt\nsection S\nA : 1e308w",
        "gantt\nsection S\nA : 1e308d\nB : 1e308d",
        "gantt\nsection S\nA : 2020-01-01, 2200-01-01",
    ] {
        assert!(
            matches!(render(huge, &theme), Err(MermaidError::TooComplex(_))),
            "expected TooComplex for {huge:?}"
        );
    }

    // `crit` after `milestone` must not overwrite Milestone status; milestone near right edge renders cleanly.
    let ms = render(
        "gantt\nsection S\nBuild : 2025-11-01, 100d\nLaunch Release : milestone, crit, 2026-02-09, 0d",
        &theme,
    )
    .unwrap();
    assert_valid_svg(&ms);
    // Multi-year span includes year in axis labels.
    assert!(ms.svg.contains("2025") && ms.svg.contains("2026"));
    // Milestone renders as a diamond polygon.
    assert!(ms.svg.contains("<polygon"));
    assert!(ms.svg.contains("Launch Release"));

    // Task IDs like `nand` and `infd` remain valid IDs rather than failing as NaN/Inf durations.
    let ids = render(
        "gantt\nsection S\nInfo task : nand, 2026-01-01, 2d\nNext info : infd, after nand, 3d\nDone : after infd, 1d",
        &theme,
    )
    .unwrap();
    assert_valid_svg(&ids);
    assert!(ids.svg.contains("Info task"));
    assert!(ids.svg.contains("Next info"));
}

#[test]
fn parser_and_svg_edge_cases_regression() {
    let theme = MermaidTheme::default();

    // Extreme pie ratio (~100% vs tiny slice) must emit a circle rather than a dropped degenerate arc.
    let extreme_pie = render("pie\n\"Dominant\" : 100000\n\"Tiny\" : 1", &theme).unwrap();
    assert_valid_svg(&extreme_pie);
    assert!(extreme_pie.svg.contains("<circle"));
    assert!(extreme_pie.svg.contains("100%"));

    // State starting with `note` (`notebook --> closed`) must not be swallowed as a note block.
    let st = render(
        "stateDiagram-v2\nnotebook --> closed\nclosed --> archived",
        &theme,
    )
    .unwrap();
    assert_valid_svg(&st);
    assert!(st.svg.contains("notebook"));
    assert!(st.svg.contains("closed"));
    assert!(st.svg.contains("archived"));

    // Trapezoid + Parallelogram on the same flowchart line must not greedily match across nodes.
    let fc = render("flowchart LR\nA[/Trap\\] --> B[/Para/]", &theme).unwrap();
    assert_valid_svg(&fc);
    assert!(fc.svg.contains(">Trap<"));
    assert!(fc.svg.contains(">Para<"));
    assert!(!fc.svg.contains("Trap\\] --> B[/Para"));

    // Sequence diagram with hyphenated `-x` participants on either side and `box ... end`.
    let seq = render(
        "sequenceDiagram\nbox Backend\nparticipant service-x\nparticipant db\nend\nalt ok\nservice-x -> db: query\nClient ->> service-xml: GET\nAlice->>service-x-ray: ping\nservice-x->>db: query\nend",
        &theme,
    )
    .unwrap();
    assert_valid_svg(&seq);
    for expected in [
        "service-x",
        "db",
        "Client",
        "service-xml",
        "Alice",
        "service-x-ray",
        "GET",
        "ping",
        "query",
        "alt",
    ] {
        assert!(
            seq.svg.contains(&format!(">{expected}<")),
            "expected sequence SVG to contain exact label {expected:?}"
        );
    }
    assert!(!seq.svg.contains(">Client -&gt;&gt; service<"));
    assert!(!seq.svg.contains(">ml<"));

    // `readable_on` handles 3-digit hex (`#fff`) and `rgb(...)` fills properly.
    assert_eq!(theme.readable_on("#fff"), "#14141a");
    assert_eq!(theme.readable_on("#000"), "#ffffff");
    assert_eq!(theme.readable_on("rgb(255, 255, 255)"), "#14141a");
    assert_eq!(theme.readable_on("rgb(10, 10, 20)"), "#ffffff");

    // `&amp;lt;` decodes to `&lt;` (displayed as literal `&lt;`, not `<`).
    let amp = render("flowchart TD\nA[\"&amp;lt;tag&amp;gt;\"]", &theme).unwrap();
    assert_valid_svg(&amp);
    assert!(amp.svg.contains("&amp;lt;tag&amp;gt;"));
}
