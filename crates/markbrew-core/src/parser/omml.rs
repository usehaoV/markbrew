use std::collections::HashSet;

const MAX_OMML_DEPTH: usize = 128;
const MAX_OMML_NODES: usize = 16_384;

/// 从 OOXML 事件流收集的轻量 OMML 事件。
#[derive(Debug, Clone)]
pub(crate) enum OmmlEvent {
    Start {
        is_math_ns: bool,
        local: String,
        attrs: Vec<(String, String)>,
    },
    Empty {
        is_math_ns: bool,
        local: String,
        attrs: Vec<(String, String)>,
    },
    End {
        is_math_ns: bool,
        local: String,
    },
    Text(String),
}

#[derive(Debug, Clone)]
enum OmmlNode {
    Element {
        is_math_ns: bool,
        local: String,
        attrs: Vec<(String, String)>,
        children: Vec<OmmlNode>,
    },
    Text(String),
}

impl OmmlNode {
    fn attr(&self, name: &str) -> Option<&str> {
        match self {
            Self::Element { attrs, .. } => attrs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str()),
            Self::Text(_) => None,
        }
    }

    fn is_math_tag(&self, tag: &str) -> bool {
        matches!(self, Self::Element { is_math_ns: true, local, .. } if local == tag)
    }

    fn children(&self) -> &[OmmlNode] {
        match self {
            Self::Element { children, .. } => children,
            Self::Text(_) => &[],
        }
    }

    fn find_math_child(&self, tag: &str) -> Option<&OmmlNode> {
        self.children().iter().find(|c| c.is_math_tag(tag))
    }

    fn math_children<'a>(&'a self, tag: &'a str) -> impl Iterator<Item = &'a OmmlNode> + 'a {
        self.children().iter().filter(move |c| c.is_math_tag(tag))
    }

    fn prop_val(&self, prop_container: &str, prop_tag: &str) -> Option<&str> {
        self.find_math_child(prop_container)
            .and_then(|pr| pr.find_math_child(prop_tag))
            .and_then(|node| node.attr("val"))
    }

    fn has_truthy_prop(&self, prop_container: &str, prop_tag: &str) -> bool {
        self.find_math_child(prop_container)
            .and_then(|pr| pr.find_math_child(prop_tag))
            .is_some_and(|node| is_omml_flag_true(node.attr("val")))
    }
}

fn is_omml_flag_true(val: Option<&str>) -> bool {
    match val {
        None => true,
        Some(v) => !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off"
        ),
    }
}

struct RenderCtx<'a> {
    warned_tags: &'a mut HashSet<String>,
    warnings: &'a mut Vec<String>,
}

impl RenderCtx<'_> {
    fn warn_once(&mut self, key: &str, msg: String) {
        if self.warned_tags.insert(key.to_string()) {
            self.warnings.push(msg);
        }
    }
}

/// 将一段顶层 `<m:oMath>` 或 `<m:oMathPara>` 事件流渲染为 `$...$` 或 `$$...$$`。
pub(crate) fn render_omml_events(
    events: &[OmmlEvent],
    display: bool,
    warned_tags: &mut HashSet<String>,
    warnings: &mut Vec<String>,
) -> Option<String> {
    let mut ctx = RenderCtx {
        warned_tags,
        warnings,
    };
    let roots = build_tree(events, &mut ctx);
    if roots.is_empty() {
        return None;
    }

    let mut parts = Vec::new();
    for root in &roots {
        let mut buf = String::new();
        render_node(root, 0, &mut buf, &mut ctx);
        let trimmed = buf.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed.to_string());
        }
    }

    if parts.is_empty() {
        return None;
    }

    let body = parts.join(r" \\ ");
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }

    if display {
        Some(format!("$${trimmed}$$"))
    } else {
        Some(format!("${trimmed}$"))
    }
}

fn build_tree(events: &[OmmlEvent], ctx: &mut RenderCtx<'_>) -> Vec<OmmlNode> {
    let mut stack: Vec<OmmlNode> = Vec::new();
    let mut roots: Vec<OmmlNode> = Vec::new();
    let mut node_count = 0usize;
    let mut skipped_depth = 0usize;

    for ev in events {
        match ev {
            OmmlEvent::Start {
                is_math_ns,
                local,
                attrs,
            } => {
                if skipped_depth > 0 {
                    skipped_depth += 1;
                    continue;
                }
                if stack.len() >= MAX_OMML_DEPTH {
                    ctx.warn_once(
                        "__depth__",
                        format!(
                            "DOCX OMML 数学公式嵌套超过安全上限（{MAX_OMML_DEPTH}），超深部分已降级忽略。"
                        ),
                    );
                    skipped_depth = 1;
                    continue;
                }
                if node_count >= MAX_OMML_NODES {
                    ctx.warn_once(
                        "__nodes__",
                        format!(
                            "DOCX OMML 数学公式节点数超过安全上限（{MAX_OMML_NODES}），超出部分已截断。"
                        ),
                    );
                    skipped_depth = 1;
                    continue;
                }
                node_count += 1;
                stack.push(OmmlNode::Element {
                    is_math_ns: *is_math_ns,
                    local: local.clone(),
                    attrs: attrs.clone(),
                    children: Vec::new(),
                });
            }
            OmmlEvent::Empty {
                is_math_ns,
                local,
                attrs,
            } => {
                if skipped_depth > 0 {
                    continue;
                }
                if node_count >= MAX_OMML_NODES {
                    ctx.warn_once(
                        "__nodes__",
                        format!(
                            "DOCX OMML 数学公式节点数超过安全上限（{MAX_OMML_NODES}），超出部分已截断。"
                        ),
                    );
                    continue;
                }
                node_count += 1;
                let node = OmmlNode::Element {
                    is_math_ns: *is_math_ns,
                    local: local.clone(),
                    attrs: attrs.clone(),
                    children: Vec::new(),
                };
                push_completed_node(&mut stack, &mut roots, node);
            }
            OmmlEvent::End { is_math_ns, local } => {
                if skipped_depth > 0 {
                    skipped_depth -= 1;
                    continue;
                }
                if let Some(top) = stack.last()
                    && matches!(
                        top,
                        OmmlNode::Element {
                            is_math_ns: top_ns,
                            local: top_local,
                            ..
                        } if *top_ns == *is_math_ns && top_local == local
                    )
                {
                    let completed = stack.pop().expect("checked non-empty");
                    push_completed_node(&mut stack, &mut roots, completed);
                } else if let Some(completed) = stack.pop() {
                    push_completed_node(&mut stack, &mut roots, completed);
                }
            }
            OmmlEvent::Text(text) => {
                if skipped_depth > 0 || text.is_empty() {
                    continue;
                }
                push_completed_node(&mut stack, &mut roots, OmmlNode::Text(text.clone()));
            }
        }
    }

    while let Some(completed) = stack.pop() {
        push_completed_node(&mut stack, &mut roots, completed);
    }

    roots
}

fn push_completed_node(stack: &mut [OmmlNode], roots: &mut Vec<OmmlNode>, node: OmmlNode) {
    if let Some(OmmlNode::Element { children, .. }) = stack.last_mut() {
        children.push(node);
    } else {
        roots.push(node);
    }
}

fn render_children(nodes: &[OmmlNode], depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    for child in nodes {
        render_node(child, depth, out, ctx);
    }
}

fn render_child_to_string(node: &OmmlNode, depth: usize, ctx: &mut RenderCtx<'_>) -> String {
    let mut s = String::new();
    render_node(node, depth + 1, &mut s, ctx);
    s.trim().to_string()
}

fn render_node(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    if depth >= MAX_OMML_DEPTH {
        ctx.warn_once(
            "__depth__",
            format!("DOCX OMML 数学公式嵌套超过安全上限（{MAX_OMML_DEPTH}），超深部分已降级忽略。"),
        );
        return;
    }

    match node {
        OmmlNode::Text(_) => {}
        OmmlNode::Element {
            is_math_ns: false,
            local,
            children,
            ..
        } => match local.as_str() {
            "t" => {
                let raw = collect_direct_text(children);
                push_math_text(out, &raw);
            }
            "rPr" | "pPr" | "tblPr" | "tcPr" => {}
            _ => render_children(children, depth + 1, out, ctx),
        },
        OmmlNode::Element {
            is_math_ns: true,
            local,
            children,
            ..
        } => {
            if is_property_tag(local) {
                return;
            }
            match local.as_str() {
                "oMathPara" => {
                    let omaths: Vec<&OmmlNode> = node.math_children("oMath").collect();
                    if omaths.is_empty() {
                        render_children(children, depth + 1, out, ctx);
                    } else {
                        let rendered: Vec<String> = omaths
                            .into_iter()
                            .map(|m| render_child_to_string(m, depth, ctx))
                            .filter(|s| !s.is_empty())
                            .collect();
                        push_latex_fragment(out, &rendered.join(r" \\ "));
                    }
                }
                "oMath" | "e" | "num" | "den" | "sup" | "sub" | "deg" | "lim" | "fName" | "box"
                | "borderBox" => {
                    render_children(children, depth + 1, out, ctx);
                }
                "r" => render_run(node, out),
                "t" => {
                    let raw = collect_direct_text(children);
                    push_math_text(out, &raw);
                }
                "f" => render_fraction(node, depth, out, ctx),
                "sSup" => render_sup(node, depth, out, ctx),
                "sSub" => render_sub(node, depth, out, ctx),
                "sSubSup" => render_sub_sup(node, depth, out, ctx),
                "sPre" => render_pre(node, depth, out, ctx),
                "rad" => render_radical(node, depth, out, ctx),
                "nary" => render_nary(node, depth, out, ctx),
                "d" => render_delimiter(node, depth, out, ctx),
                "m" => render_matrix(node, depth, out, ctx),
                "acc" => render_accent(node, depth, out, ctx),
                "bar" => render_bar(node, depth, out, ctx),
                "limLow" => render_lim_low(node, depth, out, ctx),
                "limUpp" => render_lim_upp(node, depth, out, ctx),
                "func" => render_func(node, depth, out, ctx),
                "eqArr" => render_eq_arr(node, depth, out, ctx),
                "groupChr" => render_group_chr(node, depth, out, ctx),
                "phant" => {}
                other => {
                    ctx.warn_once(
                        other,
                        format!(
                            "DOCX OMML 包含暂未完整支持的数学元素 <m:{other}>，已降级为文本提取。"
                        ),
                    );
                    let fallback = collect_visible_text(node, depth);
                    push_math_text(out, &fallback);
                }
            }
        }
    }
}

fn is_property_tag(local: &str) -> bool {
    local.ends_with("Pr")
        || matches!(
            local,
            "chr"
                | "begChr"
                | "endChr"
                | "sepChr"
                | "degHide"
                | "subHide"
                | "supHide"
                | "limLoc"
                | "grow"
                | "pos"
                | "vertJc"
                | "type"
                | "nor"
                | "sty"
                | "scr"
                | "lit"
                | "brk"
                | "mcs"
                | "mc"
                | "mcPr"
                | "count"
                | "mcJc"
        )
}

fn render_run(node: &OmmlNode, out: &mut String) {
    let is_normal = node.has_truthy_prop("rPr", "nor");
    let mut raw = String::new();
    for child in node.children() {
        if let OmmlNode::Element {
            local, children, ..
        } = child
            && local == "t"
        {
            raw.push_str(&collect_direct_text(children));
        }
    }
    if raw.is_empty() {
        return;
    }

    if is_normal {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && trimmed.is_ascii() && trimmed.chars().any(|c| c.is_alphabetic()) {
            let escaped = escape_latex_text(trimmed);
            push_latex_fragment(out, &format!(r"\text{{{escaped}}}"));
            return;
        }
    }

    push_math_text(out, &raw);
}

fn escape_latex_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str(r"\textbackslash "),
            '{' | '}' | '%' | '#' | '&' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn render_fraction(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let num = node
        .find_math_child("num")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let den = node
        .find_math_child("den")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();

    let frac_type = node.prop_val("fPr", "type").unwrap_or("bar");
    let rendered = match frac_type {
        "noBar" => format!(r"\binom{{{num}}}{{{den}}}"),
        "lin" => format!("{num}/{den}"),
        _ => format!(r"\frac{{{num}}}{{{den}}}"),
    };
    push_latex_fragment(out, &rendered);
}

fn render_sup(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let base = node
        .find_math_child("e")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let sup = node
        .find_math_child("sup")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let rendered = format!("{}^{}", format_script_base(&base), format_script_arg(&sup));
    push_latex_fragment(out, &rendered);
}

fn render_sub(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let base = node
        .find_math_child("e")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let sub = node
        .find_math_child("sub")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let rendered = format!("{}_{}", format_script_base(&base), format_script_arg(&sub));
    push_latex_fragment(out, &rendered);
}

fn render_sub_sup(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let base = node
        .find_math_child("e")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let sub = node
        .find_math_child("sub")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let sup = node
        .find_math_child("sup")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let rendered = format!(
        "{}_{}^{}",
        format_script_base(&base),
        format_script_arg(&sub),
        format_script_arg(&sup)
    );
    push_latex_fragment(out, &rendered);
}

fn render_pre(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let base = node
        .find_math_child("e")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let sub = node
        .find_math_child("sub")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let sup = node
        .find_math_child("sup")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let mut rendered = String::from("{}");
    if !sub.is_empty() {
        rendered.push('_');
        rendered.push_str(&format_script_arg(&sub));
    }
    if !sup.is_empty() {
        rendered.push('^');
        rendered.push_str(&format_script_arg(&sup));
    }
    rendered.push_str(&base);
    push_latex_fragment(out, &rendered);
}

fn format_script_arg(arg: &str) -> String {
    let trimmed = arg.trim();
    if trimmed.len() == 1 && trimmed.as_bytes()[0].is_ascii_alphanumeric() {
        trimmed.to_string()
    } else {
        format!("{{{trimmed}}}")
    }
}

fn format_script_base(base: &str) -> String {
    let trimmed = base.trim();
    if trimmed.is_empty() {
        return String::from("{}");
    }
    if trimmed.len() == 1 && trimmed.as_bytes()[0].is_ascii_alphanumeric() {
        return trimmed.to_string();
    }
    if trimmed.starts_with('\\')
        && trimmed[1..].bytes().all(|b| b.is_ascii_alphabetic())
        && trimmed.len() > 1
    {
        return trimmed.to_string();
    }
    if (trimmed.starts_with('(') && trimmed.ends_with(')'))
        || (trimmed.starts_with(r"\left") && trimmed.contains(r"\right"))
    {
        return trimmed.to_string();
    }
    if trimmed.chars().count() == 1 {
        return trimmed.to_string();
    }
    format!("{{{trimmed}}}")
}

fn render_radical(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let deg_hidden = node.has_truthy_prop("radPr", "degHide");
    let deg = if deg_hidden {
        String::new()
    } else {
        node.find_math_child("deg")
            .map(|n| render_child_to_string(n, depth, ctx))
            .unwrap_or_default()
    };
    let expr = node
        .find_math_child("e")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();

    let rendered = if deg.is_empty() {
        format!(r"\sqrt{{{expr}}}")
    } else {
        format!(r"\sqrt[{deg}]{{{expr}}}")
    };
    push_latex_fragment(out, &rendered);
}

fn render_nary(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let chr = node.prop_val("naryPr", "chr").unwrap_or("∫");
    let op = map_nary_operator(chr);

    let sub_hidden = node.has_truthy_prop("naryPr", "subHide");
    let sup_hidden = node.has_truthy_prop("naryPr", "supHide");

    let sub = if sub_hidden {
        String::new()
    } else {
        node.find_math_child("sub")
            .map(|n| render_child_to_string(n, depth, ctx))
            .unwrap_or_default()
    };
    let sup = if sup_hidden {
        String::new()
    } else {
        node.find_math_child("sup")
            .map(|n| render_child_to_string(n, depth, ctx))
            .unwrap_or_default()
    };
    let body = node
        .find_math_child("e")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();

    let mut rendered = op;
    if !sub.is_empty() {
        rendered.push('_');
        rendered.push_str(&format_script_arg(&sub));
    }
    if !sup.is_empty() {
        rendered.push('^');
        rendered.push_str(&format_script_arg(&sup));
    }
    if !body.is_empty() {
        rendered.push(' ');
        rendered.push_str(&body);
    }
    push_latex_fragment(out, &rendered);
}

fn map_nary_operator(chr: &str) -> String {
    match chr.trim() {
        "∑" => String::from(r"\sum"),
        "∏" => String::from(r"\prod"),
        "∐" => String::from(r"\coprod"),
        "∫" | "" => String::from(r"\int"),
        "∬" => String::from(r"\iint"),
        "∭" => String::from(r"\iiint"),
        "∮" => String::from(r"\oint"),
        "⋃" => String::from(r"\bigcup"),
        "⋂" => String::from(r"\bigcap"),
        "⋁" => String::from(r"\bigvee"),
        "⋀" => String::from(r"\bigwedge"),
        "⨁" => String::from(r"\bigoplus"),
        "⨂" => String::from(r"\bigotimes"),
        other => {
            let mut s = String::new();
            push_math_text(&mut s, other);
            s
        }
    }
}

fn render_delimiter(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let beg = node.prop_val("dPr", "begChr").unwrap_or("(");
    let end = node.prop_val("dPr", "endChr").unwrap_or(")");
    let sep = node.prop_val("dPr", "sepChr").unwrap_or("|");

    let items: Vec<String> = node
        .math_children("e")
        .map(|e| render_child_to_string(e, depth, ctx))
        .collect();

    let sep_latex = if sep.is_empty() {
        String::from(" ")
    } else {
        let mut s = String::new();
        push_math_text(&mut s, sep);
        format!(" {s} ")
    };

    let inner = items.join(&sep_latex);
    let left_delim = map_delimiter_char(beg, true);
    let right_delim = map_delimiter_char(end, false);
    let rendered = format!(r"\left{left_delim}{inner}\right{right_delim}");
    push_latex_fragment(out, &rendered);
}

fn map_delimiter_char(raw: &str, is_left: bool) -> String {
    match raw {
        "" => String::from("."),
        "(" | ")" | "[" | "]" | "|" | "/" => raw.to_string(),
        "{" => String::from(r"\{"),
        "}" => String::from(r"\}"),
        "‖" | "∥" => String::from(r"\|"),
        "⟨" | "⟪" | "〈" => String::from(r"\langle "),
        "⟩" | "⟫" | "〉" => String::from(r"\rangle"),
        "⌈" => String::from(r"\lceil "),
        "⌉" => String::from(r"\rceil"),
        "⌊" => String::from(r"\lfloor "),
        "⌋" => String::from(r"\rfloor"),
        other => {
            if other.chars().count() == 1 {
                let mut s = String::new();
                push_math_text(&mut s, other);
                if is_left && s.starts_with('\\') {
                    s.push(' ');
                }
                s
            } else {
                String::from(".")
            }
        }
    }
}

fn render_matrix(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let mut rows = Vec::new();
    for mr in node.math_children("mr") {
        let cells: Vec<String> = mr
            .math_children("e")
            .map(|e| render_child_to_string(e, depth, ctx))
            .collect();
        rows.push(cells.join(" & "));
    }
    let body = rows.join(r" \\ ");
    let rendered = format!(r"\begin{{matrix}}{body}\end{{matrix}}");
    push_latex_fragment(out, &rendered);
}

fn render_accent(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let chr = node.prop_val("accPr", "chr").unwrap_or("\u{0302}");
    let body = node
        .find_math_child("e")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let cmd = match chr {
        "\u{0302}" | "^" | "ˆ" => r"\hat",
        "\u{0304}" | "¯" | "\u{0305}" => r"\bar",
        "\u{0303}" | "~" | "˜" => r"\tilde",
        "\u{20D7}" | "→" => r"\vec",
        "\u{0307}" | "˙" => r"\dot",
        "\u{0308}" | "¨" => r"\ddot",
        "\u{030C}" | "ˇ" => r"\check",
        "\u{0306}" | "˘" => r"\breve",
        "\u{0301}" | "´" => r"\acute",
        "\u{0300}" | "`" => r"\grave",
        _ => r"\hat",
    };
    push_latex_fragment(out, &format!(r"{cmd}{{{body}}}"));
}

fn render_bar(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let pos = node.prop_val("barPr", "pos").unwrap_or("top");
    let body = node
        .find_math_child("e")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let rendered = if pos == "bot" {
        format!(r"\underline{{{body}}}")
    } else {
        format!(r"\overline{{{body}}}")
    };
    push_latex_fragment(out, &rendered);
}

fn render_lim_low(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let base = node
        .find_math_child("e")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let lim = node
        .find_math_child("lim")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let op = format_known_operator(&base);
    let rendered = format!("{op}_{{{lim}}}");
    push_latex_fragment(out, &rendered);
}

fn render_lim_upp(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let base = node
        .find_math_child("e")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let lim = node
        .find_math_child("lim")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let op = format_known_operator(&base);
    let rendered = format!("{op}^{{{lim}}}");
    push_latex_fragment(out, &rendered);
}

fn render_func(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let fname = node
        .find_math_child("fName")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let arg = node
        .find_math_child("e")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let op = format_known_operator(&fname);
    let rendered = if arg.is_empty() {
        op
    } else if op.is_empty() {
        arg
    } else {
        format!("{op} {arg}")
    };
    push_latex_fragment(out, &rendered);
}

fn render_eq_arr(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let lines: Vec<String> = node
        .math_children("e")
        .map(|e| render_child_to_string(e, depth, ctx))
        .filter(|s| !s.is_empty())
        .collect();
    if lines.is_empty() {
        return;
    }
    let body = lines.join(r" \\ ");
    let rendered = format!(r"\begin{{aligned}}{body}\end{{aligned}}");
    push_latex_fragment(out, &rendered);
}

fn render_group_chr(node: &OmmlNode, depth: usize, out: &mut String, ctx: &mut RenderCtx<'_>) {
    let chr = node.prop_val("groupChrPr", "chr").unwrap_or("");
    let body = node
        .find_math_child("e")
        .map(|n| render_child_to_string(n, depth, ctx))
        .unwrap_or_default();
    let rendered = match chr {
        "⏟" => format!(r"\underbrace{{{body}}}"),
        "⏞" => format!(r"\overbrace{{{body}}}"),
        _ => body,
    };
    push_latex_fragment(out, &rendered);
}

fn format_known_operator(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('\\') {
        return trimmed.to_string();
    }
    if matches!(
        trimmed,
        "sin"
            | "cos"
            | "tan"
            | "cot"
            | "sec"
            | "csc"
            | "arcsin"
            | "arccos"
            | "arctan"
            | "sinh"
            | "cosh"
            | "tanh"
            | "coth"
            | "log"
            | "ln"
            | "lg"
            | "exp"
            | "lim"
            | "limsup"
            | "liminf"
            | "max"
            | "min"
            | "sup"
            | "inf"
            | "det"
            | "gcd"
            | "arg"
            | "deg"
            | "dim"
            | "hom"
            | "ker"
            | "Pr"
    ) {
        format!(r"\{trimmed}")
    } else {
        trimmed.to_string()
    }
}

fn collect_direct_text(children: &[OmmlNode]) -> String {
    let mut s = String::new();
    for child in children {
        if let OmmlNode::Text(t) = child {
            s.push_str(t);
        }
    }
    s
}

fn collect_visible_text(node: &OmmlNode, depth: usize) -> String {
    if depth >= MAX_OMML_DEPTH {
        return String::new();
    }
    match node {
        OmmlNode::Text(t) => t.clone(),
        OmmlNode::Element {
            is_math_ns,
            local,
            children,
            ..
        } => {
            if *is_math_ns && is_property_tag(local) {
                return String::new();
            }
            if !*is_math_ns && matches!(local.as_str(), "rPr" | "pPr" | "tblPr" | "tcPr") {
                return String::new();
            }
            let mut out = String::new();
            for c in children {
                out.push_str(&collect_visible_text(c, depth + 1));
            }
            out
        }
    }
}

fn ends_with_latex_command(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes[bytes.len() - 1].is_ascii_alphabetic() {
        return false;
    }
    let mut i = bytes.len();
    while i > 0 && bytes[i - 1].is_ascii_alphabetic() {
        i -= 1;
    }
    i > 0 && bytes[i - 1] == b'\\'
}

fn push_latex_fragment(out: &mut String, frag: &str) {
    if frag.is_empty() {
        return;
    }
    if ends_with_latex_command(out) && frag.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
    {
        out.push(' ');
    }
    out.push_str(frag);
}

fn push_math_text(out: &mut String, text: &str) {
    for ch in text.chars() {
        if let Some(cmd) = map_math_symbol(ch) {
            push_latex_fragment(out, cmd);
        } else {
            if ends_with_latex_command(out) && ch.is_ascii_alphabetic() {
                out.push(' ');
            }
            out.push(ch);
        }
    }
}

fn map_math_symbol(ch: char) -> Option<&'static str> {
    match ch {
        // Greek lowercase
        'α' => Some(r"\alpha"),
        'β' => Some(r"\beta"),
        'γ' => Some(r"\gamma"),
        'δ' => Some(r"\delta"),
        'ε' | 'ϵ' => Some(r"\epsilon"),
        'ζ' => Some(r"\zeta"),
        'η' => Some(r"\eta"),
        'θ' | 'ϑ' => Some(r"\theta"),
        'ι' => Some(r"\iota"),
        'κ' => Some(r"\kappa"),
        'λ' => Some(r"\lambda"),
        'μ' => Some(r"\mu"),
        'ν' => Some(r"\nu"),
        'ξ' => Some(r"\xi"),
        'π' | 'ϖ' => Some(r"\pi"),
        'ρ' | 'ϱ' => Some(r"\rho"),
        'σ' | 'ς' => Some(r"\sigma"),
        'τ' => Some(r"\tau"),
        'υ' => Some(r"\upsilon"),
        'φ' => Some(r"\varphi"),
        'ϕ' => Some(r"\phi"),
        'χ' => Some(r"\chi"),
        'ψ' => Some(r"\psi"),
        'ω' => Some(r"\omega"),
        // Greek uppercase
        'Γ' => Some(r"\Gamma"),
        'Δ' => Some(r"\Delta"),
        'Θ' => Some(r"\Theta"),
        'Λ' => Some(r"\Lambda"),
        'Ξ' => Some(r"\Xi"),
        'Π' => Some(r"\Pi"),
        'Σ' => Some(r"\Sigma"),
        'Φ' => Some(r"\Phi"),
        'Ψ' => Some(r"\Psi"),
        'Ω' => Some(r"\Omega"),
        // Common operators & relations
        '−' => Some("-"),
        '±' => Some(r"\pm"),
        '∓' => Some(r"\mp"),
        '×' => Some(r"\times"),
        '÷' => Some(r"\div"),
        '·' | '⋅' => Some(r"\cdot"),
        '≤' | '⩽' => Some(r"\le"),
        '≥' | '⩾' => Some(r"\ge"),
        '≠' => Some(r"\neq"),
        '≈' => Some(r"\approx"),
        '≡' => Some(r"\equiv"),
        '∼' => Some(r"\sim"),
        '∝' => Some(r"\propto"),
        '∞' => Some(r"\infty"),
        '∂' => Some(r"\partial"),
        '∇' => Some(r"\nabla"),
        '∈' => Some(r"\in"),
        '∉' => Some(r"\notin"),
        '⊂' => Some(r"\subset"),
        '⊃' => Some(r"\supset"),
        '⊆' => Some(r"\subseteq"),
        '⊇' => Some(r"\supseteq"),
        '∪' => Some(r"\cup"),
        '∩' => Some(r"\cap"),
        '∀' => Some(r"\forall"),
        '∃' => Some(r"\exists"),
        '∅' => Some(r"\emptyset"),
        '→' => Some(r"\to"),
        '←' => Some(r"\leftarrow"),
        '⇒' => Some(r"\Rightarrow"),
        '⇔' => Some(r"\Leftrightarrow"),
        '↔' => Some(r"\leftrightarrow"),
        '…' | '⋯' => Some(r"\cdots"),
        '′' => Some("'"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(local: &str) -> OmmlEvent {
        OmmlEvent::Start {
            is_math_ns: true,
            local: local.to_string(),
            attrs: Vec::new(),
        }
    }

    fn empty_attr(local: &str, k: &str, v: &str) -> OmmlEvent {
        OmmlEvent::Empty {
            is_math_ns: true,
            local: local.to_string(),
            attrs: vec![(k.to_string(), v.to_string())],
        }
    }

    fn end(local: &str) -> OmmlEvent {
        OmmlEvent::End {
            is_math_ns: true,
            local: local.to_string(),
        }
    }

    fn run(text: &str) -> Vec<OmmlEvent> {
        vec![
            start("r"),
            start("t"),
            OmmlEvent::Text(text.to_string()),
            end("t"),
            end("r"),
        ]
    }

    #[test]
    fn renders_binomial_cube_root_sub_sup_and_limit() {
        let mut events = vec![start("oMath")];
        // \binom{n}{k}
        events.push(start("f"));
        events.push(start("fPr"));
        events.push(empty_attr("type", "val", "noBar"));
        events.push(end("fPr"));
        events.push(start("num"));
        events.extend(run("n"));
        events.push(end("num"));
        events.push(start("den"));
        events.extend(run("k"));
        events.push(end("den"));
        events.push(end("f"));

        events.extend(run("+"));

        // \sqrt[3]{x_0^2}
        events.push(start("rad"));
        events.push(start("deg"));
        events.extend(run("3"));
        events.push(end("deg"));
        events.push(start("e"));
        events.push(start("sSubSup"));
        events.push(start("e"));
        events.extend(run("x"));
        events.push(end("e"));
        events.push(start("sub"));
        events.extend(run("0"));
        events.push(end("sub"));
        events.push(start("sup"));
        events.extend(run("2"));
        events.push(end("sup"));
        events.push(end("sSubSup"));
        events.push(end("e"));
        events.push(end("rad"));

        events.extend(run("+"));

        // \lim_{x \to \infty}
        events.push(start("limLow"));
        events.push(start("e"));
        events.extend(run("lim"));
        events.push(end("e"));
        events.push(start("lim"));
        events.extend(run("x→∞"));
        events.push(end("lim"));
        events.push(end("limLow"));

        events.push(end("oMath"));

        let mut warned = HashSet::new();
        let mut warnings = Vec::new();
        let out = render_omml_events(&events, false, &mut warned, &mut warnings);
        assert_eq!(
            out.as_deref(),
            Some(r"$\binom{n}{k}+\sqrt[3]{x_0^2}+\lim_{x\to\infty}$")
        );
        assert!(warnings.is_empty());
    }

    #[test]
    fn enforces_max_omml_depth_without_panicking() {
        let mut events = vec![start("oMath")];
        for _ in 0..(MAX_OMML_DEPTH + 16) {
            events.push(start("e"));
        }
        events.extend(run("deep"));
        for _ in 0..(MAX_OMML_DEPTH + 16) {
            events.push(end("e"));
        }
        events.push(end("oMath"));

        let mut warned = HashSet::new();
        let mut warnings = Vec::new();
        let _ = render_omml_events(&events, false, &mut warned, &mut warnings);
        assert!(warnings.iter().any(|w| w.contains("嵌套超过安全上限")));
    }
}
