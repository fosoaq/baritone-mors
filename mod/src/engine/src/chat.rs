// baritone-rs engine: chat lines with colours, a hover text and a click, as the commands that list things make them. Written for this project; upstream builds
// Minecraft's `Component`s. LGPL-3.0-or-later, see lib.rs.

/// `ChatFormatting.GRAY`.
pub const GRAY: u32 = 0xAAAAAA;
/// `ChatFormatting.DARK_GRAY`.
pub const DARK_GRAY: u32 = 0x555555;
/// `ChatFormatting.WHITE`.
pub const WHITE: u32 = 0xFFFFFF;

/// What a click on a part does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Click {
    /// The click that runs a command: the command as the player would type it after the `/`, here always one of ours (`b waypoints ...`).
    Run(String),
    /// The click that suggests a command: the text goes in the chat box.
    Suggest(String),
}

/// A piece of a line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Part {
    pub text: String,
    pub color: Option<u32>,
    pub hover: Option<String>,
    pub click: Option<Click>,
}

/// A line of chat: parts one after another. The glue puts the mod's prefix in front.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatLine {
    pub parts: Vec<Part>,
}

impl ChatLine {
    /// A line of plain text.
    pub fn plain(text: impl Into<String>) -> ChatLine {
        ChatLine { parts: vec![Part { text: text.into(), ..Part::default() }] }
    }

    /// A line of one coloured piece.
    pub fn colored(text: impl Into<String>, color: u32) -> ChatLine {
        ChatLine { parts: vec![Part { text: text.into(), color: Some(color), ..Part::default() }] }
    }

    /// A line of one piece that runs a command when clicked.
    pub fn run(text: impl Into<String>, command: impl Into<String>, hover: Option<&str>) -> ChatLine {
        ChatLine { parts: vec![Part { text: text.into(), hover: hover.map(str::to_string), click: Some(Click::Run(command.into())), ..Part::default() }] }
    }

    /// A line of one piece that puts a command in the chat box when clicked.
    pub fn suggest(text: impl Into<String>, command: impl Into<String>) -> ChatLine {
        ChatLine { parts: vec![Part { text: text.into(), click: Some(Click::Suggest(command.into())), ..Part::default() }] }
    }

    /// The same line with one more part.
    pub fn push(mut self, part: Part) -> ChatLine {
        self.parts.push(part);
        self
    }

    /// The text of the line, without the colours and clicks.
    pub fn text(&self) -> String {
        self.parts.iter().map(|p| p.text.as_str()).collect()
    }
}

/// `Paginator`'s page size.
const PAGE_SIZE: usize = 8;

/// `Paginator.paginate` and `Paginator.display`: the lines of one page of `entries`, padded with `--` to a full page, and the pager (`<< | >> n/m`) when
/// `command_prefix` is given. `page` is the argument the user gave, if any. The error is `CommandInvalidTypeException`'s text.
pub fn paginate(entries: &[ChatLine], page: Option<&str>, command_prefix: Option<&str>) -> Result<Vec<ChatLine>, String> {
    let max_page = (entries.len().saturating_sub(1)) / PAGE_SIZE + 1;
    let mut current = 1usize;
    if let Some(arg) = page {
        match arg.parse::<i32>() {
            Ok(p) if p > 0 && (p as usize) <= max_page => current = p as usize,
            Ok(_) => return Err(format!("Expected a valid page (1-{max_page}), got {arg}")),
            Err(_) => return Err("Expected Integer".to_string()),
        }
    }
    let mut out = vec![];
    let offset = (current - 1) * PAGE_SIZE;
    for i in offset..offset + PAGE_SIZE {
        match entries.get(i) {
            Some(e) => out.push(e.clone()),
            None => out.push(ChatLine::colored("--", DARK_GRAY)),
        }
    }
    let has_prev = command_prefix.is_some() && current > 1;
    let has_next = command_prefix.is_some() && current < max_page;
    let arrow = |text: &str, enabled: bool, to: usize, hover: &str| match (enabled, command_prefix) {
        (true, Some(prefix)) => Part { text: text.to_string(), hover: Some(hover.to_string()), click: Some(Click::Run(format!("{prefix} {to}"))), ..Part::default() },
        _ => Part { text: text.to_string(), color: Some(DARK_GRAY), ..Part::default() },
    };
    let pager = ChatLine { parts: vec![arrow("<<", has_prev, current.saturating_sub(1), "Click to view previous page")] }
        .push(Part { text: " | ".to_string(), color: Some(GRAY), ..Part::default() })
        .push(arrow(">>", has_next, current + 1, "Click to view next page"))
        .push(Part { text: format!(" {current}/{max_page}"), color: Some(GRAY), ..Part::default() });
    out.push(pager);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(n: usize) -> Vec<ChatLine> {
        (0..n).map(|i| ChatLine::plain(format!("line {i}"))).collect()
    }

    #[test]
    fn a_page_is_eight_lines_padded_and_a_pager() {
        let page = paginate(&lines(10), None, Some("b waypoints list")).unwrap();
        assert_eq!(page.len(), 9);
        assert_eq!(page[0].text(), "line 0");
        assert_eq!(page[7].text(), "line 7");
        assert_eq!(page[8].text(), "<< | >> 1/2");
        // next page runs the command with the number
        assert_eq!(page[8].parts[2].click, Some(Click::Run("b waypoints list 2".to_string())));
        assert_eq!(page[8].parts[0].click, None);
        let page2 = paginate(&lines(10), Some("2"), Some("b waypoints list")).unwrap();
        assert_eq!(page2[0].text(), "line 8");
        assert_eq!(page2[2].text(), "--");
        assert_eq!(page2[8].parts[0].click, Some(Click::Run("b waypoints list 1".to_string())));
        assert_eq!(page2[8].parts[2].click, None);
    }

    #[test]
    fn a_page_out_of_range_is_refused() {
        assert_eq!(paginate(&lines(3), Some("2"), None), Err("Expected a valid page (1-1), got 2".to_string()));
        assert_eq!(paginate(&lines(3), Some("x"), None), Err("Expected Integer".to_string()));
        assert_eq!(paginate(&lines(0), None, None).unwrap().len(), 9);
    }
}
