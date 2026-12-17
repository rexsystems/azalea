//! AiMarkdown.tsx: GitHub-flavoured markdown for AI replies, with action
//! buttons on fenced code blocks.

use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    div, prelude::*, px, AnyElement, App, ClipboardItem, FontStyle, FontWeight, HighlightStyle,
    InteractiveText, SharedString, StrikethroughStyle, StyledText, UnderlineStyle, Window,
};
use markdown::mdast::{AlignKind, Node};

use crate::ai_chats::{parse_suggested_actions, PendingAction};
use crate::theme::ActiveAz;
use crate::ui::controls::button;
use crate::ui::style::{r, Tw};

pub type ActionFn = Rc<dyn Fn(PendingAction, &mut Window, &mut App)>;
pub type TextFn = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// The optional handlers of `<AiMarkdown>`.
#[derive(Clone, Default)]
pub struct MdActions {
    pub on_run: Option<TextFn>,
    pub on_insert: Option<TextFn>,
    pub on_write: Option<Rc<dyn Fn(String, String, &mut Window, &mut App)>>,
    pub on_save_snippet: Option<TextFn>,
    pub pending: Vec<PendingAction>,
    pub on_approve: Option<ActionFn>,
    pub disabled: bool,
}

struct Ctx<'a> {
    id: String,
    seq: usize,
    actions: &'a MdActions,
}

impl Ctx<'_> {
    fn next_id(&mut self, kind: &str) -> SharedString {
        self.seq += 1;
        format!("{}-{kind}-{}", self.id, self.seq).into()
    }
}

/// `<AiMarkdown text=… />`. `id` keeps per-block state (Copy feedback) apart.
pub fn ai_markdown(
    id: impl Into<String>,
    text: &str,
    actions: &MdActions,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let t = cx.az().clone();
    let mut ctx = Ctx {
        id: id.into(),
        seq: 0,
        actions,
    };
    let tree = markdown::to_mdast(text, &markdown::ParseOptions::gfm()).ok();
    let blocks = match tree {
        Some(Node::Root(root)) => root.children,
        _ => Vec::new(),
    };
    let mut out = div()
        .flex()
        .flex_col()
        .gap(r(0.75))
        .min_w_0()
        .text_px(14.)
        .line_height(px(14. * 1.7))
        .text_color(t.text);
    for node in &blocks {
        if let Some(el) = block(node, &mut ctx, window, cx) {
            out = out.child(el);
        }
    }
    out.into_any_element()
}

fn block(node: &Node, ctx: &mut Ctx, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let t = cx.az().clone();
    Some(match node {
        Node::Heading(h) => {
            let base = div()
                .semibold()
                .line_height(gpui::relative(1.375))
                .min_w_0();
            let base = match h.depth {
                1 => base.text_px(20.),
                2 => base.text_px(18.),
                3 => base.text_px(16.),
                _ => base,
            };
            base.child(inline(&h.children, ctx, cx)).into_any_element()
        }
        Node::Paragraph(p) => div()
            .min_w_0()
            .child(inline(&p.children, ctx, cx))
            .into_any_element(),
        Node::List(list) => {
            let mut el = div().flex().flex_col().gap(r(0.25)).pl(r(1.25));
            let mut n = list.start.unwrap_or(1);
            for item in &list.children {
                let Node::ListItem(li) = item else { continue };
                let marker = if list.ordered {
                    let m = format!("{n}.");
                    n += 1;
                    m
                } else {
                    "•".to_string()
                };
                let mut body = div().flex().flex_col().gap(r(0.375)).min_w_0().flex_1();
                for child in &li.children {
                    if let Some(b) = block(child, ctx, window, cx) {
                        body = body.child(b);
                    }
                }
                el = el.child(
                    div()
                        .relative()
                        .flex()
                        .min_w_0()
                        .child(
                            div()
                                .absolute()
                                .left(r(-1.25))
                                .w(r(1.05))
                                .flex()
                                .justify_end()
                                .text_color(t.text_secondary)
                                .child(marker),
                        )
                        .child(body),
                );
            }
            el.into_any_element()
        }
        Node::Blockquote(q) => {
            let mut el = div()
                .flex()
                .flex_col()
                .gap(r(0.5))
                .border_l_2()
                .border_color(t.accent)
                .pl(r(0.75))
                .text_color(t.text_secondary);
            for child in &q.children {
                if let Some(b) = block(child, ctx, window, cx) {
                    el = el.child(b);
                }
            }
            el.into_any_element()
        }
        Node::ThematicBreak(_) => div().h(px(1.)).bg(t.border_subtle).into_any_element(),
        Node::Code(code) => code_block(code, ctx, window, cx),
        Node::Table(table) => {
            let widths = column_fractions(table);
            let mut el = div()
                .flex()
                .flex_col()
                .rounded_lg_tw()
                .border_1()
                .border_color(t.border_subtle)
                .overflow_hidden()
                .text_px(12.);
            for (ri, row) in table.children.iter().enumerate() {
                let Node::TableRow(row) = row else { continue };
                let header = ri == 0;
                let mut row_el = div().flex().w_full();
                for (ci, cell) in row.children.iter().enumerate() {
                    let Node::TableCell(cell) = cell else {
                        continue;
                    };
                    let align = table.align.get(ci).copied().unwrap_or(AlignKind::None);
                    let fraction = widths.get(ci).copied().unwrap_or(0.);
                    let c = div()
                        .when(fraction > 0., |d| d.flex_none().w(gpui::relative(fraction)))
                        .when(fraction <= 0., |d| d.flex_1())
                        .min_w_0()
                        .border_b_1()
                        .border_color(t.border_subtle)
                        .px_3()
                        .py_2()
                        .when(header, |d| d.semibold().bg(t.bg_card))
                        .when(matches!(align, AlignKind::Center), |d| d.text_center())
                        .when(matches!(align, AlignKind::Right), |d| d.text_right())
                        .child(inline(&cell.children, ctx, cx));
                    row_el = row_el.child(c);
                }
                el = el.child(row_el);
            }
            el.into_any_element()
        }
        Node::Html(h) => div().child(h.value.clone()).into_any_element(),
        Node::Definition(_) | Node::FootnoteDefinition(_) | Node::Yaml(_) | Node::Toml(_) => {
            return None
        }
        other => div()
            .min_w_0()
            .child(inline(std::slice::from_ref(other), ctx, cx))
            .into_any_element(),
    })
}

/// Column widths as fractions of the table, from the longest text in each
/// column (like a browser's auto table layout, roughly): short columns such
/// as a status or a number stay narrow and long descriptions get the room.
/// Each column's share is clamped so none collapses or swallows the rest.
fn column_fractions(table: &markdown::mdast::Table) -> Vec<f32> {
    let mut longest: Vec<usize> = Vec::new();
    for row in &table.children {
        let Node::TableRow(row) = row else { continue };
        for (ci, cell) in row.children.iter().enumerate() {
            let len = cell.to_string().chars().count();
            if longest.len() <= ci {
                longest.resize(ci + 1, 0);
            }
            longest[ci] = longest[ci].max(len);
        }
    }
    let weights: Vec<f32> = longest
        .iter()
        .map(|&len| (len as f32).clamp(4., 40.))
        .collect();
    let total: f32 = weights.iter().sum();
    if total <= 0. {
        return Vec::new();
    }
    weights.iter().map(|w| w / total).collect()
}

#[derive(Default)]
struct Inline {
    text: String,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, String)>,
}

fn collect(nodes: &[Node], style: HighlightStyle, out: &mut Inline, ctx: &Ctx, cx: &App) {
    let t = cx.az();
    for node in nodes {
        match node {
            Node::Text(s) => push(out, &s.value, style),
            Node::Strong(s) => collect(
                &s.children,
                HighlightStyle {
                    font_weight: Some(FontWeight::BOLD),
                    ..style
                },
                out,
                ctx,
                cx,
            ),
            Node::Emphasis(s) => collect(
                &s.children,
                HighlightStyle {
                    font_style: Some(FontStyle::Italic),
                    ..style
                },
                out,
                ctx,
                cx,
            ),
            Node::Delete(s) => collect(
                &s.children,
                HighlightStyle {
                    strikethrough: Some(StrikethroughStyle {
                        thickness: px(1.),
                        color: None,
                    }),
                    ..style
                },
                out,
                ctx,
                cx,
            ),
            Node::InlineCode(c) => {
                push(
                    out,
                    &c.value,
                    HighlightStyle {
                        background_color: Some(t.bg_card),
                        ..style
                    },
                );
            }
            Node::Link(l) => {
                let start = out.text.len();
                collect(
                    &l.children,
                    HighlightStyle {
                        color: Some(t.accent),
                        underline: Some(UnderlineStyle {
                            thickness: px(1.),
                            color: Some(t.accent),
                            wavy: false,
                        }),
                        ..style
                    },
                    out,
                    ctx,
                    cx,
                );
                out.links.push((start..out.text.len(), l.url.clone()));
            }
            Node::Break(_) => push(out, "\n", style),
            Node::Html(h) => push(out, &h.value, style),
            Node::Image(i) => push(out, &i.alt, style),
            other => {
                if let Some(children) = other.children() {
                    collect(children, style, out, ctx, cx);
                } else {
                    push(out, &other.to_string(), style);
                }
            }
        }
    }
}

fn push(out: &mut Inline, s: &str, style: HighlightStyle) {
    let start = out.text.len();
    out.text.push_str(s);
    if style != HighlightStyle::default() {
        out.highlights.push((start..out.text.len(), style));
    }
}

fn inline(nodes: &[Node], ctx: &mut Ctx, cx: &App) -> AnyElement {
    let mut acc = Inline::default();
    collect(nodes, HighlightStyle::default(), &mut acc, ctx, cx);
    let styled = StyledText::new(acc.text).with_highlights(acc.highlights);
    if acc.links.is_empty() {
        return styled.into_any_element();
    }
    let id = ctx.next_id("text");
    let ranges: Vec<Range<usize>> = acc.links.iter().map(|(r, _)| r.clone()).collect();
    let urls: Vec<String> = acc.links.into_iter().map(|(_, u)| u).collect();
    InteractiveText::new(id, styled)
        .on_click(ranges, move |ix, _, cx| {
            if let Some(url) = urls.get(ix) {
                cx.open_url(url);
            }
        })
        .into_any_element()
}

fn code_block(
    code: &markdown::mdast::Code,
    ctx: &mut Ctx,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let t = cx.az().clone();
    let lang: String = [code.lang.as_deref(), code.meta.as_deref()]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let body = code
        .value
        .strip_suffix('\n')
        .unwrap_or(&code.value)
        .to_string();
    let action = parse_suggested_actions(&format!("```{lang}\n{body}\n```"))
        .into_iter()
        .next();
    let awaiting = action
        .as_ref()
        .and_then(|a| ctx.actions.pending.iter().find(|p| *p == a).cloned());
    let is_first_pending = awaiting.is_some() && ctx.actions.pending.first() == awaiting.as_ref();
    let lower = lang.to_lowercase();
    let is_snippet =
        lower == "snippet" || lower.starts_with("snippet ") || lower.starts_with("snippet\t");
    let label = match &action {
        Some(PendingAction::Write { path, .. }) => format!("write {path}"),
        _ if is_snippet => {
            let rest = lang[7..].trim();
            if rest.is_empty() {
                "snippet".into()
            } else {
                format!("snippet · {rest}")
            }
        }
        _ if lang.is_empty() => "code".into(),
        _ => lang.clone(),
    };
    let base_id = ctx.next_id("code");
    let copy_state = window.use_keyed_state(base_id.clone(), cx, |_, _| None::<&'static str>);
    let copy_label = copy_state.read(cx).unwrap_or("Copy");
    let disabled = ctx.actions.disabled;

    let mut buttons = div()
        .flex()
        .flex_none()
        .flex_wrap()
        .justify_end()
        .gap_1()
        .child({
            let code = body.clone();
            let state = copy_state.clone();
            div()
                .id(SharedString::from(format!("{base_id}-copytip")))
                .tooltip(crate::ui::tooltip::text("Copy code"))
                .child(
                    button(SharedString::from(format!("{base_id}-copy")))
                        .xs()
                        .ghost()
                        .label(copy_label)
                        .on_click(move |_, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                            state.update(cx, |s, cx| {
                                *s = Some("Copied");
                                cx.notify();
                            });
                            window.refresh();
                            let state = state.clone();
                            cx.spawn(async move |cx| {
                                cx.background_executor().timer(Duration::from_secs(2)).await;
                                state.update(cx, |s, cx| {
                                    *s = None;
                                    cx.notify();
                                });
                                cx.update(|cx| cx.refresh_windows());
                            })
                            .detach();
                        }),
                )
        });
    if let Some(awaiting) = awaiting {
        let on_approve = ctx.actions.on_approve.clone();
        buttons = buttons.child(
            button(SharedString::from(format!("{base_id}-approve")))
                .xs()
                .label("Approve")
                .disabled(disabled || !is_first_pending)
                .on_click(move |_, window, cx| {
                    if let Some(f) = &on_approve {
                        f(awaiting.clone(), window, cx);
                    }
                }),
        );
    } else {
        match &action {
            Some(PendingAction::Shell { command }) => {
                if let Some(f) = ctx.actions.on_insert.clone() {
                    let c = command.clone();
                    buttons = buttons.child(
                        button(SharedString::from(format!("{base_id}-insert")))
                            .xs()
                            .ghost()
                            .label("Insert")
                            .disabled(disabled)
                            .on_click(move |_, window, cx| f(c.clone(), window, cx)),
                    );
                }
                if let Some(f) = ctx.actions.on_run.clone() {
                    let c = command.clone();
                    buttons = buttons.child(
                        button(SharedString::from(format!("{base_id}-run")))
                            .xs()
                            .secondary()
                            .label("Run")
                            .disabled(disabled)
                            .on_click(move |_, window, cx| f(c.clone(), window, cx)),
                    );
                }
                if let Some(f) = ctx.actions.on_save_snippet.clone() {
                    let c = command.clone();
                    buttons = buttons.child(
                        button(SharedString::from(format!("{base_id}-save")))
                            .xs()
                            .ghost()
                            .label("Save snippet")
                            .on_click(move |_, window, cx| f(c.clone(), window, cx)),
                    );
                }
            }
            Some(PendingAction::Write { path, content }) => {
                if let Some(f) = ctx.actions.on_write.clone() {
                    let (p, c) = (path.clone(), content.clone());
                    buttons = buttons.child(
                        button(SharedString::from(format!("{base_id}-write")))
                            .xs()
                            .secondary()
                            .label("Write")
                            .disabled(disabled)
                            .on_click(move |_, window, cx| f(p.clone(), c.clone(), window, cx)),
                    );
                }
            }
            None => {}
        }
    }

    div()
        .flex()
        .flex_col()
        .min_w_0()
        .overflow_hidden()
        .rounded_xl_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_card)
        .child(
            div()
                .flex()
                .min_h_8()
                .items_center()
                .justify_between()
                .gap_2()
                .border_b_1()
                .border_color(t.border_subtle)
                .px_3()
                .py_1()
                .text_xs_tw()
                .medium()
                .text_color(t.text_secondary)
                .child(div().min_w_0().truncate().child(label))
                .child(buttons),
        )
        .child(
            div()
                .px_3()
                .py_3()
                .font_family("JetBrains Mono")
                .text_px(12.5)
                .line_height(px(12.5 * 1.7))
                .child(body),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_gfm() {
        let tree = markdown::to_mdast(
            "| a | b |\n|---|--:|\n| 1 | 2 |\n\n~~x~~",
            &markdown::ParseOptions::gfm(),
        )
        .unwrap();
        let s = format!("{tree:?}");
        assert!(s.contains("Table"));
        assert!(s.contains("Delete"));
    }

    #[test]
    fn table_columns_follow_their_content() {
        let tree = markdown::to_mdast(
            "| id | description |\n|---|---|\n| 1 | a much longer description of the thing |",
            &markdown::ParseOptions::gfm(),
        )
        .unwrap();
        let markdown::mdast::Node::Root(root) = tree else {
            panic!()
        };
        let markdown::mdast::Node::Table(table) = &root.children[0] else {
            panic!()
        };
        let w = super::column_fractions(table);
        assert_eq!(w.len(), 2);
        assert!((w[0] + w[1] - 1.).abs() < 1e-5);
        assert!(w[1] > w[0] * 4., "{w:?}");
    }
}
