//! Desktop window layout (taffy flexbox). `DesktopLayout`: the header bar with its theme button,
//! the terminal viewport and the status strip. `WorkspaceLayout`: the same window with a
//! collapsible sidebar and tabbed panes. Logical px in, logical px out.

use taffy::prelude::{
    AlignItems, FlexDirection, JustifyContent, NodeId, Size, Style, TaffyMaxContent, TaffyTree,
    auto, length, percent, zero,
};

/// x0, y0, x1, y1.
pub type Rect = [f32; 4];

const HEADER_HEIGHT: f32 = 40.0;
const STATUS_HEIGHT: f32 = 26.0;
const GUTTER: f32 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DesktopLayout {
    pub header_bar: Rect,
    /// Hit-rect of the theme toggle, inside the header.
    pub theme_button: Rect,
    pub terminal_viewport: Rect,
    pub status_strip: Rect,
}

impl DesktopLayout {
    pub fn compute(width: f32, height: f32) -> Self {
        let mut tree: TaffyTree<()> = TaffyTree::new();
        let mut node = |style: Style, children: &[NodeId]| {
            tree.new_with_children(style, children)
                .expect("add layout node")
        };
        let gutter = || taffy::Rect {
            left: length(GUTTER),
            right: length(GUTTER),
            top: zero(),
            bottom: zero(),
        };
        let bar = |height: f32| Style {
            size: Size {
                width: auto(),
                height: length(height),
            },
            flex_shrink: 0.0,
            align_items: AlignItems::CENTER,
            padding: gutter(),
            ..Default::default()
        };
        let button = node(
            Style {
                size: Size {
                    width: length(120.0),
                    height: length(24.0),
                },
                ..Default::default()
            },
            &[],
        );
        let header = node(bar(HEADER_HEIGHT), &[button]);
        let terminal = node(
            Style {
                flex_grow: 1.0,
                margin: taffy::Rect {
                    left: length(GUTTER),
                    right: length(GUTTER),
                    top: zero(),
                    bottom: zero(),
                },
                ..Default::default()
            },
            &[],
        );
        let status = node(bar(STATUS_HEIGHT), &[]);
        let root = node(
            Style {
                flex_direction: FlexDirection::Column,
                size: Size {
                    width: length(width),
                    height: length(height),
                },
                ..Default::default()
            },
            &[header, terminal, status],
        );
        tree.compute_layout(root, Size::MAX_CONTENT)
            .expect("compute layout");
        let rect = |id: NodeId, parent: Rect| {
            let layout = tree.layout(id).expect("layout of a tree node");
            let (x, y) = (parent[0] + layout.location.x, parent[1] + layout.location.y);
            [x, y, x + layout.size.width, y + layout.size.height]
        };
        let header_bar = rect(header, [0.0; 4]);
        Self {
            header_bar,
            theme_button: rect(button, header_bar),
            terminal_viewport: rect(terminal, [0.0; 4]),
            status_strip: rect(status, [0.0; 4]),
        }
    }
}

const SIDEBAR_WIDTH: f32 = 260.0;
const TAB_HEIGHT: f32 = 30.0;
const FIELD_HEIGHT: f32 = 28.0;
const COMPOSER_HEIGHT: f32 = 96.0;

/// The sidebar: the `Room별 | 상태별` toggle, the search field and the Seat list under them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SidebarLayout {
    pub panel: Rect,
    pub mode_toggle: Rect,
    pub search: Rect,
    pub list: Rect,
}

/// One pane: its tab bar, its body and, when asked for, the composer under the body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneLayout {
    pub tab_bar: Rect,
    pub body: Rect,
    pub composer: Option<Rect>,
}

/// The workspace window: header, collapsible sidebar, the Primary pane and an optional Side
/// pane in a 50/50 split, the status strip, and the sheet of an open modal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorkspaceLayout {
    pub header_bar: Rect,
    /// Header buttons: sidebar toggle, theme toggle, split toggle.
    pub sidebar_button: Rect,
    pub theme_button: Rect,
    pub split_button: Rect,
    pub sidebar: Option<SidebarLayout>,
    pub primary: PaneLayout,
    /// The 1px divider and the Side pane.
    pub side: Option<(Rect, PaneLayout)>,
    pub status_strip: Rect,
    pub modal: Option<Rect>,
}

impl WorkspaceLayout {
    pub fn compute(
        width: f32,
        height: f32,
        sidebar_open: bool,
        side_open: bool,
        primary_composer: bool,
        side_composer: bool,
        modal_open: bool,
    ) -> Self {
        let mut tree: TaffyTree<()> = TaffyTree::new();
        let mut node = |style: Style, children: &[NodeId]| {
            tree.new_with_children(style, children)
                .expect("add layout node")
        };
        // A box of a fixed size; `None` stretches across its container.
        let fixed = |width: Option<f32>, height: Option<f32>| Style {
            size: Size {
                width: width.map_or(auto(), length),
                height: height.map_or(auto(), length),
            },
            flex_shrink: 0.0,
            ..Default::default()
        };
        // A box that takes an equal share of what is left.
        let fill = |flex_direction: FlexDirection| Style {
            flex_direction,
            flex_grow: 1.0,
            flex_basis: length(0.0),
            min_size: Size {
                width: length(0.0),
                height: length(0.0),
            },
            ..Default::default()
        };
        let padded = |style: Style, x: f32, y: f32, gap: f32| Style {
            padding: taffy::Rect {
                left: length(x),
                right: length(x),
                top: length(y),
                bottom: length(y),
            },
            gap: Size {
                width: length(gap),
                height: length(gap),
            },
            ..style
        };
        let buttons = [28.0, 120.0, 28.0].map(|width| node(fixed(Some(width), Some(24.0)), &[]));
        let spacer = node(fill(FlexDirection::Row), &[]);
        let header = node(
            Style {
                align_items: AlignItems::CENTER,
                ..padded(fixed(None, Some(HEADER_HEIGHT)), GUTTER, 0.0, 8.0)
            },
            &[buttons[0], buttons[1], spacer, buttons[2]],
        );
        let mut columns = Vec::new();
        let sidebar = sidebar_open.then(|| {
            let fields = [(); 2].map(|()| node(fixed(None, Some(FIELD_HEIGHT)), &[]));
            let list = node(fill(FlexDirection::Column), &[]);
            let panel = Style {
                flex_direction: FlexDirection::Column,
                ..padded(fixed(Some(SIDEBAR_WIDTH), None), 8.0, 8.0, 6.0)
            };
            let panel = node(panel, &[fields[0], fields[1], list]);
            columns.push(panel);
            (panel, fields, list)
        });
        let divider = side_open.then(|| node(fixed(Some(1.0), None), &[]));
        let mut pane = |composer: bool| {
            let tab_bar = node(fixed(None, Some(TAB_HEIGHT)), &[]);
            let body = node(fill(FlexDirection::Column), &[]);
            let composer = composer.then(|| node(fixed(None, Some(COMPOSER_HEIGHT)), &[]));
            let parts: Vec<NodeId> = [Some(tab_bar), Some(body), composer]
                .into_iter()
                .flatten()
                .collect();
            (
                node(fill(FlexDirection::Column), &parts),
                tab_bar,
                body,
                composer,
            )
        };
        let primary = pane(primary_composer);
        let side = divider.map(|divider| (divider, pane(side_composer)));
        let panes: Vec<NodeId> = [Some(primary.0), side.map(|s| s.0), side.map(|s| s.1.0)]
            .into_iter()
            .flatten()
            .collect();
        let panes = node(padded(fill(FlexDirection::Row), GUTTER, 0.0, 0.0), &panes);
        columns.push(panes);
        let middle = node(fill(FlexDirection::Row), &columns);
        let status = node(fixed(None, Some(STATUS_HEIGHT)), &[]);
        let window = Size {
            width: length(width),
            height: length(height),
        };
        let root = node(
            Style {
                flex_direction: FlexDirection::Column,
                size: window,
                ..Default::default()
            },
            &[header, middle, status],
        );
        // The sheet of an open modal is centered over the window, with a margin it never
        // crosses. Without a modal there is nothing to lay out for it.
        let modal = modal_open.then(|| {
            let sheet = node(
                Style {
                    max_size: Size {
                        width: percent(1.0),
                        height: percent(1.0),
                    },
                    ..fixed(Some(520.0), Some(380.0))
                },
                &[],
            );
            let overlay = node(
                Style {
                    size: window,
                    align_items: AlignItems::CENTER,
                    justify_content: JustifyContent::CENTER,
                    ..padded(Style::DEFAULT, 24.0, 24.0, 0.0)
                },
                &[sheet],
            );
            (sheet, overlay)
        });
        for top in std::iter::once(root).chain(modal.map(|(_, overlay)| overlay)) {
            tree.compute_layout(top, Size::MAX_CONTENT)
                .expect("compute layout");
        }
        let rect = |id: NodeId, parent: Rect| {
            let layout = tree.layout(id).expect("layout of a tree node");
            let (x, y) = (parent[0] + layout.location.x, parent[1] + layout.location.y);
            [x, y, x + layout.size.width, y + layout.size.height]
        };
        let header_bar = rect(header, [0.0; 4]);
        let middle = rect(middle, [0.0; 4]);
        let panes = rect(panes, middle);
        let pane = |(column, tab_bar, body, composer): (NodeId, NodeId, NodeId, Option<NodeId>)| {
            let column = rect(column, panes);
            PaneLayout {
                tab_bar: rect(tab_bar, column),
                body: rect(body, column),
                composer: composer.map(|composer| rect(composer, column)),
            }
        };
        Self {
            header_bar,
            sidebar_button: rect(buttons[0], header_bar),
            theme_button: rect(buttons[1], header_bar),
            split_button: rect(buttons[2], header_bar),
            sidebar: sidebar.map(|(panel, fields, list)| {
                let panel = rect(panel, middle);
                SidebarLayout {
                    panel,
                    mode_toggle: rect(fields[0], panel),
                    search: rect(fields[1], panel),
                    list: rect(list, panel),
                }
            }),
            primary: pane(primary),
            side: side.map(|(divider, side)| (rect(divider, panes), pane(side))),
            status_strip: rect(status, [0.0; 4]),
            modal: modal.map(|(sheet, _)| rect(sheet, [0.0; 4])),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_regions_stack_and_the_theme_button_sits_inside_the_header() {
        let l = DesktopLayout::compute(900.0, 640.0);
        assert_eq!(l.header_bar, [0.0, 0.0, 900.0, 40.0]);
        assert_eq!(l.theme_button, [12.0, 8.0, 132.0, 32.0]);
        assert_eq!(l.terminal_viewport, [12.0, 40.0, 888.0, 614.0]);
        assert_eq!(l.status_strip, [0.0, 614.0, 900.0, 640.0]);
    }

    #[test]
    fn resizing_moves_only_the_flexible_viewport_and_the_strip_below_it() {
        let (small, large) = (
            DesktopLayout::compute(400.0, 200.0),
            DesktopLayout::compute(1600.0, 1000.0),
        );
        assert_eq!(small.theme_button, large.theme_button);
        assert_eq!(small.terminal_viewport, [12.0, 40.0, 388.0, 174.0]);
        assert_eq!(large.terminal_viewport, [12.0, 40.0, 1588.0, 974.0]);
        assert_eq!(large.status_strip[1], 974.0);
        // Too short for both bars: the viewport collapses instead of going negative.
        let tiny = DesktopLayout::compute(300.0, 50.0).terminal_viewport;
        assert!(tiny[3] >= tiny[1]);
    }

    #[test]
    fn the_workspace_stacks_header_panes_and_strip_with_an_optional_sidebar() {
        let closed = WorkspaceLayout::compute(1100.0, 720.0, false, false, false, false, false);
        assert_eq!(closed.header_bar, [0.0, 0.0, 1100.0, 40.0]);
        assert_eq!(closed.sidebar_button, [12.0, 8.0, 40.0, 32.0]);
        assert_eq!(closed.theme_button, [48.0, 8.0, 168.0, 32.0]);
        assert_eq!(closed.split_button, [1060.0, 8.0, 1088.0, 32.0]);
        assert_eq!(closed.primary.tab_bar, [12.0, 40.0, 1088.0, 70.0]);
        assert_eq!(closed.primary.body, [12.0, 70.0, 1088.0, 694.0]);
        assert_eq!(closed.status_strip, [0.0, 694.0, 1100.0, 720.0]);
        assert_eq!(
            (closed.sidebar, closed.side, closed.modal),
            (None, None, None)
        );
        assert_eq!(closed.primary.composer, None);

        let open = WorkspaceLayout::compute(1100.0, 720.0, true, false, false, false, false);
        let sidebar = open.sidebar.unwrap();
        assert_eq!(sidebar.panel, [0.0, 40.0, 260.0, 694.0]);
        assert_eq!(sidebar.mode_toggle, [8.0, 48.0, 252.0, 76.0]);
        assert_eq!(sidebar.search, [8.0, 82.0, 252.0, 110.0]);
        assert_eq!(sidebar.list, [8.0, 116.0, 252.0, 686.0]);
        assert_eq!(open.primary.body, [272.0, 70.0, 1088.0, 694.0]);
        // The header and the strip do not move with the sidebar.
        assert_eq!(open.header_bar, closed.header_bar);
        assert_eq!(open.status_strip, closed.status_strip);
    }

    #[test]
    fn the_side_pane_splits_evenly_and_each_pane_has_its_own_composer() {
        let split = WorkspaceLayout::compute(1125.0, 720.0, true, true, false, true, false);
        let (divider, side) = split.side.unwrap();
        // 1125 - 260 sidebar - 2 x 12 gutter - 1 divider = 840: 420 each.
        assert_eq!(split.primary.body, [272.0, 70.0, 692.0, 694.0]);
        assert_eq!(divider, [692.0, 40.0, 693.0, 694.0]);
        assert_eq!(side.tab_bar, [693.0, 40.0, 1113.0, 70.0]);
        assert_eq!(side.body, [693.0, 70.0, 1113.0, 598.0]);
        assert_eq!(side.composer, Some([693.0, 598.0, 1113.0, 694.0]));
        assert_eq!(split.primary.composer, None);
        let both = WorkspaceLayout::compute(1125.0, 720.0, false, true, true, true, false);
        assert_eq!(both.primary.composer.unwrap()[1], 598.0);
        assert_eq!(both.primary.body[3], 598.0);
        // Too small for both panes: they collapse instead of going negative.
        let tiny = WorkspaceLayout::compute(200.0, 60.0, true, true, true, true, false);
        let (_, side) = tiny.side.unwrap();
        for rect in [tiny.primary.body, side.body] {
            assert!(rect[2] >= rect[0] && rect[3] >= rect[1], "{rect:?}");
        }
    }

    #[test]
    fn the_modal_sheet_is_centered_and_stays_inside_the_window() {
        let large = WorkspaceLayout::compute(1100.0, 720.0, true, true, false, false, true);
        assert_eq!(large.modal, Some([290.0, 170.0, 810.0, 550.0]));
        // The rest of the window is laid out as without it.
        let plain = WorkspaceLayout::compute(1100.0, 720.0, true, true, false, false, false);
        assert_eq!(
            WorkspaceLayout {
                modal: None,
                ..large
            },
            plain
        );
        let small = WorkspaceLayout::compute(300.0, 200.0, false, false, false, false, true);
        assert_eq!(small.modal, Some([24.0, 24.0, 276.0, 176.0]));
    }
}
