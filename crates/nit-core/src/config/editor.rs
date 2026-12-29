/// Editor display preferences.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct EditorConfig {
    pub tab_width: u8,
    /// Wrap long lines to the pane width without modifying the buffer.
    pub soft_wrap: bool,
    /// Style Markdown and align tables in the editor without changing the source.
    pub markdown_style: bool,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            tab_width: 4,
            soft_wrap: true,
            markdown_style: true,
        }
    }
}
