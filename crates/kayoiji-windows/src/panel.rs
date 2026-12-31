//! 候補ウインドウに描く内容。エンジンの表示内容 (`View`) から、行とその中の欄を作る。
//! 描くのは Win32 の側 (`tsf::window`) で、ここは OS に依存しないのでテストできる。

use kayoiji_core::engine::{Mode, View};

/// 絵文字モードで一度に見せる行の数。macOS の候補ウインドウ (`src/lib/emoji.ts`) と同じ。
const EMOJI_VISIBLE_ROWS: usize = 6;
/// 区切りを付けた読みの変換結果を 1 行に並べる時の、文節の間の印。
const LIVE_SEPARATOR: &str = " | ";
/// 学習で覚えている候補に付ける印。
const LEARNED_MARK: &str = " •";
const COMPOSING_GUIDE: &str = "Space 変換  変換キー 区切り  Enter 確定  Esc 取消";
/// 「かな」(変換キー) で区切りを付けて、ここまでの変換を出している時の案内。
const LIVE_GUIDE: &str = "Enter このまま確定  Space 候補を選ぶ";
/// 補完が出ている時の案内。
const COMPLETIONS_GUIDE: &str = "Tab 選ぶ  Space 変換";
/// 補完を選んでいる時の案内。
const COMPLETING_GUIDE: &str = "Tab 次  Shift+Tab 前  Enter 確定  Esc 戻る";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Panel {
    /// 上から順の行。行の中の欄は左から並べる。
    pub rows: Vec<Vec<Cell>>,
    /// 最後の行の下に、小さく出す説明。
    pub footer: String,
    /// 欄を同じ幅で並べるか (絵文字の格子)。false なら、欄の幅は文字に合わせる。
    pub grid: bool,
}

impl Panel {
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.footer.is_empty()
    }
}

fn cell(text: impl Into<String>, selected: bool) -> Cell {
    Cell {
        text: text.into(),
        selected,
    }
}

/// `view` の時に候補ウインドウに出す内容。出すものが無ければ空。
pub fn panel(view: &View) -> Panel {
    match view.mode {
        Mode::Direct => Panel::default(),
        Mode::Composing => composing_panel(view),
        Mode::Converting => converting_panel(view),
        Mode::Emoji => emoji_panel(view),
        Mode::Menu => menu_panel(view),
    }
}

/// 文節ごとの表記の行。文節が 2 つ以上ある時だけ、どの文節を選んでいるかを示す。
fn segments_row(view: &View) -> Option<Vec<Cell>> {
    (view.segments.len() > 1).then(|| {
        view.segments
            .iter()
            .enumerate()
            .map(|(index, segment)| cell(segment.clone(), view.focus == Some(index)))
            .collect()
    })
}

fn composing_panel(view: &View) -> Panel {
    let mut rows: Vec<Vec<Cell>> = segments_row(view).into_iter().collect();
    // 区切りを付けた読みは、変換するとどうなるかを、案内の代わりに見せる。未確定文字列はかなのまま。
    let footer = if !view.candidates.is_empty() {
        // 補完。番号で選べるのは、Tab で選び始めてから。
        rows.extend(view.candidates.iter().enumerate().map(|(index, candidate)| {
            let number = if view.selected.is_some() { format!("{} ", index + 1) } else { String::new() };
            vec![cell(format!("{number}{candidate}"), view.selected == Some(index))]
        }));
        let guide = if view.selected.is_some() { COMPLETING_GUIDE } else { COMPLETIONS_GUIDE };
        guide.to_string()
    } else if view.live.is_empty() {
        COMPOSING_GUIDE.to_string()
    } else {
        rows.push(vec![cell(view.live.join(LIVE_SEPARATOR), false)]);
        if view.commits_live { LIVE_GUIDE.to_string() } else { String::new() }
    };
    Panel {
        rows,
        footer,
        grid: false,
    }
}

fn menu_panel(view: &View) -> Panel {
    let mut rows: Vec<Vec<Cell>> = view
        .candidates
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let note = if view.recall == Some(index) { "  かなに戻す" } else { "" };
            vec![cell(format!("{} {item}{note}", index + 1), view.selected == Some(index))]
        })
        .collect();
    if rows.is_empty() {
        rows.push(vec![cell("取り消した入力も、確定した入力もありません", false)]);
    }
    let enter = if view.selected.is_some() && view.selected == view.recall { "かなに戻す" } else { "確定" };
    Panel {
        rows,
        footer: format!("Enter {enter}  Esc 閉じる"),
        grid: false,
    }
}

fn converting_panel(view: &View) -> Panel {
    let mut rows: Vec<Vec<Cell>> = segments_row(view).into_iter().collect();
    if let Some(query) = &view.narrowing {
        rows.push(vec![cell(format!("絞り込み {query}"), false)]);
    }
    rows.extend(
        view.candidates
            .iter()
            .enumerate()
            .map(|(index, candidate)| {
                let mark = if view.learned.get(index) == Some(&true) { LEARNED_MARK } else { "" };
                vec![cell(format!("{} {candidate}{mark}", index + 1), view.selected == Some(index))]
            }),
    );
    if view.candidates.is_empty() {
        rows.push(vec![cell("見つかりません", false)]);
    }
    let forgettable = view.selected.is_some_and(|selected| view.learned.get(selected) == Some(&true));
    let guide = match (&view.narrowing, forgettable) {
        (Some(_), _) => "Enter 選択  Esc 戻る",
        (None, true) => "/ 絞り込み  Ctrl+Delete 忘れる",
        (None, false) => "/ 絞り込み",
    };
    Panel {
        rows,
        footer: format!("{}  {}/{}  {guide}", view.reading, view.page + 1, view.page_count.max(1)),
        grid: false,
    }
}

fn emoji_panel(view: &View) -> Panel {
    let Some(emoji) = &view.emoji else {
        return Panel::default();
    };
    let columns = emoji.columns.max(1);
    let selected_row = view.selected.map_or(0, |selected| selected / columns);
    let rows = view.candidates.len().div_ceil(columns);
    // 選んでいる行を、なるべく上から 3 行目に置く。
    let start = selected_row.saturating_sub(2).min(rows.saturating_sub(EMOJI_VISIBLE_ROWS));
    let title = match emoji.group {
        Some(group) => format!("{} {}/{}", emoji.groups.get(group).map_or("", String::as_str), group + 1, emoji.groups.len()),
        None => format!("検索 {}", emoji.query),
    };
    let mut lines = vec![vec![cell(title, false)]];
    for row in start..(start + EMOJI_VISIBLE_ROWS).min(rows) {
        let cells = (row * columns..((row + 1) * columns).min(view.candidates.len()))
            .map(|index| cell(view.candidates[index].clone(), view.selected == Some(index)))
            .collect();
        lines.push(cells);
    }
    if view.candidates.is_empty() {
        lines.push(vec![cell("見つかりません", false)]);
    }
    if !emoji.variants.is_empty() {
        lines.push(
            emoji
                .variants
                .iter()
                .enumerate()
                .map(|(index, text)| cell(text.clone(), emoji.variant == Some(index)))
                .collect(),
        );
    }
    Panel {
        rows: lines,
        footer: format!("{}  Shift+←→ 分類  Tab 肌の色  Enter 確定  Esc やめる", emoji.name),
        grid: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kayoiji_core::emoji_search::EmojiView;
    use kayoiji_core::engine::InputMode;

    fn view(mode: Mode) -> View {
        View {
            input_mode: InputMode::Japanese,
            mode,
            reading: String::new(),
            candidates: Vec::new(),
            selected: None,
            learned: Vec::new(),
            recall: None,
            page: 0,
            page_count: 0,
            emoji: None,
            segments: Vec::new(),
            focus: None,
            narrowing: None,
            live: Vec::new(),
            commits_live: false,
            retyping: false,
            composition: 0,
        }
    }

    fn texts(panel: &Panel) -> Vec<Vec<String>> {
        panel
            .rows
            .iter()
            .map(|row| row.iter().map(|cell| cell.text.clone()).collect())
            .collect()
    }

    #[test]
    fn nothing_is_shown_in_direct_input() {
        assert!(panel(&view(Mode::Direct)).is_empty());
    }

    #[test]
    fn typing_kana_shows_only_the_key_guide() {
        // Arrange
        let view = View {
            reading: "かな".to_string(),
            ..view(Mode::Composing)
        };

        // Act
        let panel = panel(&view);

        // Assert
        assert!(panel.rows.is_empty());
        assert_eq!(panel.footer, COMPOSING_GUIDE);
    }

    #[test]
    fn completions_are_listed_and_numbered_only_while_choosing() {
        // Arrange
        let on = |selected| View {
            reading: "かよ".to_string(),
            candidates: vec!["通い".to_string(), "Kayoiji".to_string()],
            selected,
            ..view(Mode::Composing)
        };

        // Act
        let (offered, choosing) = (panel(&on(None)), panel(&on(Some(1))));

        // Assert
        assert_eq!(texts(&offered), [["通い"], ["Kayoiji"]]);
        assert_eq!(offered.footer, COMPLETIONS_GUIDE);
        assert_eq!(texts(&choosing), [["1 通い"], ["2 Kayoiji"]]);
        assert!(choosing.rows[1][0].selected);
        assert_eq!(choosing.footer, COMPLETING_GUIDE);
    }

    #[test]
    fn a_learned_candidate_is_marked_and_can_be_forgotten_when_selected() {
        // Arrange
        let on = |selected| View {
            reading: "きょう".to_string(),
            candidates: vec!["京".to_string(), "今日".to_string()],
            learned: vec![true, false],
            selected: Some(selected),
            page_count: 1,
            ..view(Mode::Converting)
        };

        // Act
        let (learned, other) = (panel(&on(0)), panel(&on(1)));

        // Assert
        assert_eq!(texts(&learned), [["1 京 •"], ["2 今日"]]);
        assert!(learned.footer.contains("Ctrl+Delete 忘れる"));
        assert!(!other.footer.contains("Ctrl+Delete"));
    }

    #[test]
    fn marked_clauses_show_their_conversion_while_typing() {
        // Arrange
        let view = View {
            reading: "かんいにゅうりょく".to_string(),
            live: vec!["簡易".to_string(), "入力".to_string()],
            ..view(Mode::Composing)
        };

        // Act
        let panel = panel(&view);

        // Assert
        assert_eq!(texts(&panel), [["簡易 | 入力"]]);
        assert!(!panel.rows[0][0].selected);
        assert!(panel.footer.is_empty());
    }

    #[test]
    fn a_retyped_clause_is_marked_among_the_other_clauses() {
        // Arrange
        let view = View {
            reading: "にゅう".to_string(),
            segments: vec!["簡易".to_string(), "にゅう".to_string(), "する".to_string()],
            focus: Some(1),
            ..view(Mode::Composing)
        };

        // Act
        let panel = panel(&view);

        // Assert
        assert_eq!(texts(&panel), [["簡易", "にゅう", "する"]]);
        let selected: Vec<bool> = panel.rows[0].iter().map(|cell| cell.selected).collect();
        assert_eq!(selected, [false, true, false]);
        assert_eq!(panel.footer, COMPOSING_GUIDE);
    }

    #[test]
    fn menu_items_are_numbered_with_the_selected_one_marked() {
        // Arrange
        let view = View {
            candidates: vec!["簡単に入力".to_string(), "感嘆に入力".to_string()],
            selected: Some(1),
            page_count: 1,
            ..view(Mode::Menu)
        };

        // Act
        let panel = panel(&view);

        // Assert
        assert_eq!(texts(&panel), [["1 簡単に入力"], ["2 感嘆に入力"]]);
        assert!(!panel.rows[0][0].selected);
        assert!(panel.rows[1][0].selected);
        assert_eq!(panel.footer, "Enter 確定  Esc 閉じる");
        assert!(!panel.grid);
    }

    #[test]
    fn the_menu_item_that_goes_back_to_kana_is_noted() {
        // Arrange
        let menu = View {
            candidates: vec!["今日は晴れ".to_string(), "にほんご".to_string()],
            selected: Some(0),
            recall: Some(1),
            page_count: 1,
            ..view(Mode::Menu)
        };
        let recalling = View {
            selected: Some(1),
            ..menu.clone()
        };

        // Act
        let (first, second) = (panel(&menu), panel(&recalling));

        // Assert: Enter の案内は、選んでいる項目に合わせる。
        assert_eq!(texts(&first), [["1 今日は晴れ"], ["2 にほんご  かなに戻す"]]);
        assert_eq!(first.footer, "Enter 確定  Esc 閉じる");
        assert_eq!(second.footer, "Enter かなに戻す  Esc 閉じる");
    }

    #[test]
    fn an_empty_menu_says_there_is_nothing_to_restore() {
        // Arrange
        let view = view(Mode::Menu);

        // Act
        let panel = panel(&view);

        // Assert
        assert_eq!(texts(&panel), [["取り消した入力も、確定した入力もありません"]]);
        assert!(!panel.rows[0][0].selected);
        assert_eq!(panel.footer, "Enter 確定  Esc 閉じる");
    }

    #[test]
    fn candidates_are_numbered_with_the_selected_one_marked() {
        // Arrange
        let view = View {
            reading: "きょう".to_string(),
            candidates: vec!["今日".to_string(), "京".to_string()],
            selected: Some(1),
            page: 0,
            page_count: 2,
            ..view(Mode::Converting)
        };

        // Act
        let panel = panel(&view);

        // Assert
        assert_eq!(texts(&panel), [["1 今日"], ["2 京"]]);
        assert!(!panel.rows[0][0].selected);
        assert!(panel.rows[1][0].selected);
        assert_eq!(panel.footer, "きょう  1/2  / 絞り込み");
    }

    #[test]
    fn the_focused_segment_and_the_narrowing_reading_are_shown_above_the_candidates() {
        // Arrange
        let view = View {
            reading: "し".to_string(),
            candidates: vec!["指".to_string()],
            selected: Some(0),
            page_count: 1,
            segments: vec!["多".to_string(), "指".to_string()],
            focus: Some(1),
            narrowing: Some("ゆび".to_string()),
            ..view(Mode::Converting)
        };

        // Act
        let panel = panel(&view);

        // Assert
        assert_eq!(texts(&panel), vec![vec!["多", "指"], vec!["絞り込み ゆび"], vec!["1 指"]]);
        assert!(!panel.rows[0][0].selected);
        assert!(panel.rows[0][1].selected);
        assert_eq!(panel.footer, "し  1/1  Enter 選択  Esc 戻る");
    }

    #[test]
    fn the_emoji_grid_shows_six_rows_around_the_selection() {
        // Arrange: 2 列で 20 個 (10 行)。15 番目 (8 行目) を選んでいる
        let view = View {
            candidates: (0..20).map(|index| index.to_string()).collect(),
            selected: Some(15),
            emoji: Some(EmojiView {
                query: String::new(),
                groups: vec!["動物".to_string(), "旗".to_string()],
                group: Some(0),
                columns: 2,
                name: "猫".to_string(),
                variants: Vec::new(),
                variant: None,
            }),
            ..view(Mode::Emoji)
        };

        // Act
        let panel = panel(&view);

        // Assert: 見出しの後に、5 行目 (8 から) から 6 行
        let rows = texts(&panel);
        assert_eq!(rows[0], ["動物 1/2"]);
        assert_eq!(rows[1], ["8", "9"]);
        assert_eq!(rows.len(), 1 + 6);
        assert!(panel.rows[4][1].selected);
        assert!(panel.grid);
    }
}
