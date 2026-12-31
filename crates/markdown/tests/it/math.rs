//! Math: which text is a formula, what a formula becomes, and that neither can be abused.

use std::time::{Duration, Instant};

use ot_markdown::{
    Block, Document, Inline, MAX_TEX_BYTES, parse, parse_for_view, parse_with_math,
    to_aligned_text, to_mathml, to_plain_text,
};

/// The document's formulas, `d:` before a display block and `i:` before an inline one.
fn formulas(markdown: &str) -> Vec<String> {
    fn inlines(content: &[Inline], out: &mut Vec<String>) {
        for inline in content {
            match inline {
                Inline::Math { tex, .. } => out.push(format!("i:{tex}")),
                Inline::Emphasis { content }
                | Inline::Strong { content }
                | Inline::Strikethrough { content }
                | Inline::Link { content, .. } => inlines(content, out),
                _ => {}
            }
        }
    }
    fn blocks(all: &[Block], out: &mut Vec<String>) {
        for block in all {
            match block {
                Block::Math { tex, .. } => out.push(format!("d:{tex}")),
                Block::Paragraph { content } | Block::Heading { content, .. } => {
                    inlines(content, out);
                }
                Block::List { items, .. } => items.iter().for_each(|i| blocks(&i.blocks, out)),
                Block::Quote { blocks: inner } => blocks(inner, out),
                Block::Collapsible { summary, children } => {
                    inlines(summary, out);
                    blocks(children, out);
                }
                Block::Table { header, rows, .. } => std::iter::once(header)
                    .chain(rows)
                    .flat_map(|row| &row.cells)
                    .for_each(|cell| inlines(&cell.content, out)),
                Block::Code { .. } | Block::Rule => {}
            }
        }
    }
    let mut out = Vec::new();
    blocks(&parse_with_math(markdown).blocks, &mut out);
    out
}

/// Text that has no math parses to what it is without math.
fn assert_text(markdown: &str) {
    assert_eq!(parse_with_math(markdown), parse(markdown), "{markdown:?}");
}

#[test]
fn all_five_forms_are_math() {
    assert_eq!(formulas("So $E = mc^2$ holds."), ["i:E = mc^2"]);
    assert_eq!(formulas("$$\n\\sum_{i=1}^n i\n$$"), ["d:\\sum_{i=1}^n i"]);
    assert_eq!(
        formulas("So \\(a_1 * b * c_2\\) holds."),
        ["i:a_1 * b * c_2"]
    );
    assert_eq!(
        formulas("\\[\na &= b \\\\\n- c\n= d\n\\]"),
        ["d:a &= b \\\\\n- c\n= d"]
    );
    assert_eq!(formulas("```math\n\\frac{1}{2}\n```"), ["d:\\frac{1}{2}"]);
    assert_eq!(formulas("~~~ math\nx\n~~~\n"), ["d:x"]);
}

#[test]
fn display_math_splits_its_paragraph() {
    let text = |text: &str| Block::Paragraph {
        content: vec![Inline::Text {
            text: text.to_owned(),
        }],
    };
    assert_eq!(
        parse_with_math("Before\n$$x$$\nafter").blocks,
        [
            text("Before"),
            Block::Math {
                tex: "x".to_owned(),
                source: "$$x$$".to_owned()
            },
            text("after"),
        ]
    );
}

#[test]
fn math_is_found_inside_other_markup() {
    assert_eq!(
        formulas("**bold $x_1$** and [$y$](https://a.b)"),
        ["i:x_1", "i:y"]
    );
    assert_eq!(
        formulas("# About $x$\n\n- a $y$\n- b\n  $$\n  z\n  $$\n"),
        ["i:x", "i:y", "d:z"]
    );
    assert_eq!(formulas("> \\[\n> a\n> > b\n> \\]"), ["d:a\n > b"]);
    assert_eq!(
        formulas("| a | b |\n|---|---|\n| $\\|x\\|$ | $$y$$ |"),
        ["i:|x|", "i:y"]
    );
    assert_eq!(
        formulas("the $n$th, $x$-axis, ($y$), 其中$z$是"),
        ["i:n", "i:x", "i:y", "i:z"]
    );
    assert_eq!(
        formulas("<details><summary>S $a$</summary>\n\n$b$\n\n</details>"),
        ["i:a", "i:b"]
    );
    assert_eq!(formulas("$$ \\text{if $x$} $$"), ["d:\\text{if $x$}"]);
    assert_eq!(formulas("\\\\$x$ and $a \\$ b$"), ["i:x", "i:a \\$ b"]);
}

#[test]
fn money_and_other_dollars_stay_text() {
    for markdown in [
        "$5 and $10",
        "It costs $5-$10, or $5/$10.",
        "$5 a month, or 10$",
        "$20 and she has 30$.",
        "US$5 and A$6",
        "\\$x\\$ and \\$5",
        "$HOME/$USER:$PATH and ${A}/${B}",
        "$ x $",
        "$$ and $$$ and $",
        "$$ $$",
        "\\(\\) \\[ \\]",
        "\\\\(x\\\\)",
        "\\[docs\\](https://example.com)",
        "https://a.b/?x=$y&z=$w",
        "- costs $$\n- also $$",
        "$a\n\nb$ and $$a\n\nb$$",
        "| $a | b$ |\n|---|---|\n| $$c | d$$ |",
    ] {
        assert_text(markdown);
    }
}

#[test]
fn code_and_html_are_never_touched() {
    for markdown in [
        "`$x$` and ``\\(x\\)``",
        "$a `b$` c$",
        "```\n$x$\n```\n\n    $$y$$\n",
        "```sh\necho $A $B$\n```",
        "~~~\n\\[x\\]\n~~~",
        "<a title=\"$x$\">",
        "<https://a.b/$x$>",
        "```mathematica\nx\n```",
    ] {
        assert_text(markdown);
    }
    // A link's address keeps what was cut out of it.
    let doc = parse_with_math("[a](https://x.y/$b$c)");
    assert_eq!(doc.blocks, parse("[a](https://x.y/$b$c)").blocks);
}

#[test]
fn with_math_off_the_tree_is_the_same_and_the_source_is_kept() {
    let source = "So $x$ and \\(y\\)";
    let doc = parse_for_view(source);
    assert_eq!(doc.blocks, parse(source).blocks);
    assert_eq!(doc.with_math().into_owned(), parse_with_math(source));
    let plain = parse_for_view("No **such** thing");
    assert_eq!(plain, parse("No **such** thing"));
    assert_eq!(plain.with_math().into_owned(), plain);
}

#[test]
fn a_half_received_formula_is_text_until_it_closes() {
    for source in [
        "Then $E = mc^2$ is",
        "$$\na + b\n$$",
        "\\(a_1\\)",
        "```math\nx + y\n```",
    ] {
        let mut seen = false;
        for (at, _) in source.char_indices().chain([(source.len(), ' ')]) {
            let found = !formulas(&source[..at]).is_empty();
            assert!(found || !seen, "{:?} went back to text", &source[..at]);
            seen = found;
        }
        assert!(seen, "{source:?}");
    }
    // No price is a formula for a moment either.
    let prices = "Between $5-$10, $5/$10, or $5 and $10";
    for (at, _) in prices.char_indices() {
        assert_text(&prices[..at]);
    }
}

#[test]
fn plain_text_gives_back_the_tex() {
    let source = "So $E = mc^2$, \\(x\\):\n\n\\[\ny\n\\]";
    assert_eq!(
        to_plain_text(&parse_with_math(source)),
        "So $E = mc^2$, \\(x\\):\n\\[\ny\n\\]"
    );
}

#[test]
fn a_copied_table_has_the_tex() {
    let doc = parse_with_math("| a |\n|---|\n| $x_1$ |");
    let Some(Block::Table {
        alignments,
        header,
        rows,
    }) = doc.blocks.first()
    else {
        panic!("not a table: {doc:?}");
    };
    assert_eq!(to_aligned_text(alignments, header, rows), "a\n-----\n$x_1$");
}

#[test]
fn unclosed_delimiters_take_linear_time() {
    // Quadratic work over any of these takes minutes in a test build.
    for piece in [
        "$",
        "$a ",
        "$$a ",
        "\\(a ",
        "\\[a ",
        "$x\n",
        "a$5-",
        "$`",
        "$1 b ",
        "> $a\n> b ",
    ] {
        let started = Instant::now();
        let source = piece.repeat(10_000);
        let _ = parse_with_math(&source);
        let took = started.elapsed();
        assert!(took < Duration::from_secs(5), "{piece:?} took {took:?}");
    }
    let (small, large) = ("word $a ".repeat(10_000), "word $a ".repeat(40_000));
    let time = |source: &str| {
        (0..3)
            .map(|_| {
                let started = Instant::now();
                let _ = parse_with_math(source);
                started.elapsed()
            })
            .min()
            .unwrap()
    };
    // Load on the machine can slow one round, or one side of it. Quadratic work is about 16 times
    // slower in every round, so one round under 12 is enough.
    let mut rounds = Vec::new();
    let linear = (0..10).any(|_| {
        let (small, large) = (time(&small), time(&large));
        rounds.push((small, large));
        large < small * 12
    });
    assert!(
        linear,
        "4 times the text, (small, large) in each round: {rounds:?}"
    );
}

#[test]
fn common_tex_is_typeset() {
    for tex in [
        "E = mc^2",
        "\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}",
        "\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}",
        "\\begin{pmatrix} a & b \\\\ c & d \\end{pmatrix}",
        "\\begin{aligned} a &= b \\\\ &= c \\end{aligned}",
        "f(x) = \\begin{cases} 1 & x < 0 \\\\ 2 & \\text{otherwise} \\end{cases}",
        "\\left( \\sum_{i=1}^{n} x_i \\right)^2 \\le \\mathbb{R}",
        "\\begin{array}{c|c} a & b \\\\ \\hline c & d \\end{array}",
        "\\bigl( \\color{red} x \\not= \\hat{y} \\bigr)",
        "\\underbrace{a+b}_{n} \\xrightarrow{f} \\operatorname{arg\\,max}",
        "\\boxed{x = \\{ \\frac{1}{2} \\}} \\tag{1}",
        "\\bm{x} \\mathscr{L} \\mathbbm{1} \\mbox{a b}",
        "\\sqrt[3]{x} \\overline{ab} \\vec{v} \\lVert x \\rVert",
    ] {
        for display in [false, true] {
            let html = to_mathml(tex, display).unwrap_or_else(|why| panic!("{tex}: {why}"));
            assert!(
                html.starts_with("<math") && html.ends_with("</math>"),
                "{html}"
            );
        }
    }
}

#[test]
fn tex_that_cannot_be_read_says_why() {
    for (tex, why) in [
        ("\\frac{1", "cannot be typeset"),
        ("\\nosuchthing", "cannot be typeset: "),
        ("a_1_2", "cannot be typeset: "),
        (&*"x".repeat(MAX_TEX_BYTES + 1), "too long"),
        (
            &*format!("{}x{}", "{".repeat(200), "}".repeat(200)),
            "nested too deep",
        ),
    ] {
        let error = to_mathml(tex, false).unwrap_err();
        assert!(error.contains(why), "{error}");
        assert!(!error.contains('\n'), "{error}");
    }
    // Deep without a brace: what would overflow the library's stack.
    for piece in [
        "\\sqrt", "\\boxed{", "\\left(", "\\frac1", "\\relax", "x^\\hat", "\\text",
    ] {
        for count in [900, 5_000] {
            let _ = to_mathml(&(piece.repeat(count) + " x"), true);
        }
    }
    assert!(to_mathml(&("\\sqrt".repeat(900) + " x"), true).is_err());
    let macros = to_mathml("\\def\\a{\\a\\a}\\a", true).unwrap_err();
    assert!(macros.contains("macro"), "{macros}");
}

#[test]
fn symbols_that_are_markup_are_escaped() {
    let html = to_mathml("a < b > c \\& d \\not< e \\ll f", false).unwrap();
    for escaped in ["&lt;</mo>", "&gt;</mo>", "&amp;</m", "&lt;\u{338}"] {
        assert!(html.contains(escaped), "{escaped} in {html}");
    }
}

#[test]
fn scripts_have_their_base_and_a_line_stretches() {
    let html = to_mathml("a + \\lim_{x \\to 0} b", true).unwrap();
    assert!(html.contains("<munder><mi>lim</mi><mrow>"), "{html}");
    let html = to_mathml("\\overline{ab}", true).unwrap();
    assert!(
        html.contains("<mo class=\"bar\" stretchy=\"true\">\u{203e}</mo></mover>"),
        "{html}"
    );
}

/// Every tag in `html`, with its attributes' names.
fn tags(html: &str) -> Vec<(String, Vec<String>)> {
    html.split('<')
        .skip(1)
        .map(|tag| {
            let tag = tag.split('>').next().unwrap_or_default();
            let name = tag
                .trim_start_matches('/')
                .split([' ', '/'])
                .next()
                .unwrap_or_default();
            let mut attributes: Vec<String> = tag
                .split('"')
                .step_by(2)
                .filter_map(|part| part.trim().strip_suffix('='))
                .map(|part| part.rsplit(' ').next().unwrap_or_default().to_owned())
                .collect();
            attributes.sort();
            (name.to_owned(), attributes)
        })
        .collect()
}

#[test]
fn hostile_tex_adds_no_element_or_attribute() {
    const HOSTILE: [&str; 10] = [
        "<script>alert(1)</script>",
        "<img src=x onerror=alert(1)>",
        "\"><svg onload=alert(1)>",
        "</math><b>x</b>",
        "' onclick='x",
        "&lt;b&gt;",
        "<!--",
        "]]><a href=\"javascript:x\">",
        // Elements MathML has, so only escaping keeps them out.
        "<mi>pwn</mi>",
        "<mtext class=\"menv-align\">x</mtext>",
    ];
    // Every way the TeX's own text gets out: as text, a name, a class, a colour, a length, a link.
    const PLACES: [&str; 19] = [
        "@",
        "\\text{@}",
        "\\textbf{@}",
        "\\mbox{@}",
        "\\operatorname{@}",
        "\\mathrm{@}",
        "\\mathbb{@}",
        "\\color{@} x",
        "\\textcolor{@}{x}",
        "\\colorbox{@}{x}",
        "\\href{@}{x}",
        "\\url{@}",
        "\\class{@}{x}",
        "\\begin{@} x \\end{@}",
        "\\begin{array}{@} x \\end{array}",
        "\\hspace{@} x",
        "\\tag{@} x",
        "\\boxed{@}",
        "\\def\\a{@} \\a \\left@ x \\right@",
    ];
    let known = |name: &str| {
        name == "math"
            || name.starts_with('m')
                && name.len() <= 10
                && !["marquee", "meta", "map", "main", "mark", "menu", "meter"].contains(&name)
    };
    let mut typeset = 0;
    for place in PLACES {
        for hostile in HOSTILE {
            let tex = place.replace('@', hostile);
            let Ok(html) = to_mathml(&tex, false) else {
                continue;
            };
            typeset += 1;
            // `mtext` is only ever what `\\text` and its kin make, so one more is the TeX's own.
            let texts = html.matches("<mtext").count();
            assert!(texts <= place.matches('@').count(), "{tex}: {html}");
            assert!(!html.contains("<mi>pwn"), "{tex}: {html}");
            for (name, attributes) in tags(&html) {
                assert!(known(&name), "{tex}: <{name}> in {html}");
                for attribute in attributes {
                    assert!(
                        !attribute.starts_with("on")
                            && !["href", "src", "id", "xlink:href"].contains(&attribute.as_str()),
                        "{tex}: {attribute} in {html}"
                    );
                }
            }
        }
    }
    assert!(
        typeset > 20,
        "only {typeset} were typeset, so little was tested"
    );
    let html = to_mathml("\\text{<img src=x>}", false).unwrap();
    assert!(html.contains("&lt;img src=x&gt;"), "{html}");
}

/// Any run of TeX and Markdown fragments parses, typesets or is refused, without a panic.
#[test]
fn any_input_is_safe() {
    const PIECES: &[&str] = &[
        "$",
        "$$",
        "$$$",
        "\\(",
        "\\)",
        "\\[",
        "\\]",
        "\\",
        "`",
        "```",
        "```math\n",
        "\n",
        "\n\n",
        "> ",
        "- ",
        "| ",
        "|---|\n",
        "**",
        "_",
        "^",
        "{",
        "}",
        "&",
        "\\\\",
        "<b>",
        "https://a.b/",
        "\\frac",
        "\\sqrt",
        "\\left(",
        "\\right)",
        "\\begin{matrix}",
        "\\end{matrix}",
        "\\text{",
        "\\color{red}",
        "\\not",
        "\\def\\a{",
        "\\a",
        "#1",
        "%",
        "é",
        "部",
        "1",
        "x",
        " ",
        "+",
        "=",
        "\u{FDD0}",
        "0\u{FDD1}",
        "\t",
        "+++ t\n",
        "+++\n",
        "\\hline",
        "\\limits",
        "'",
        "~",
    ];
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut below = |n: usize| {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        (state.wrapping_mul(0x2545_F491_4F6C_DD1D) % n as u64) as usize
    };
    std::panic::set_hook(Box::new(|_| {}));
    for _ in 0..20_000 {
        let source: String = (0..below(30))
            .map(|_| PIECES[below(PIECES.len())])
            .collect();
        let doc = parse_with_math(&source);
        let json = serde_json::to_string(&doc).unwrap();
        assert_eq!(serde_json::from_str::<Document>(&json).unwrap(), doc);
        // No placeholder is left behind.
        if !source.contains(['\u{FDD0}', '\u{FDD1}']) {
            assert!(!json.contains(['\u{FDD0}', '\u{FDD1}']), "{source:?}");
        }
        let _ = to_mathml(&source, true);
    }
}
