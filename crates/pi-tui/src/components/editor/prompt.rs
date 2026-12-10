use super::*;

impl Editor {
    pub fn set_working(&mut self, working: bool) {
        if self.working == working {
            return;
        }
        self.working = working;
        self.working_frame = 0;
        self.restart_working_animation();
        self.update_prompt_cell();
    }

    pub fn set_working_indicator(&mut self, options: Option<LoaderIndicatorOptions>) -> Result<(), EditorError> {
        let frames = options.as_ref().and_then(|options| options.frames.clone());
        if frames
            .as_ref()
            .is_some_and(|frames| frames.iter().any(|frame| visible_width(frame) != 1))
        {
            return Err(EditorError(
                "Editor working indicator frames must occupy exactly one terminal cell".to_owned(),
            ));
        }
        self.working_frames = match frames {
            Some(frames) => frames,
            None => DEFAULT_PROMPT_FRAMES
                .iter()
                .map(|frame| (self.prompt_prefix_fn)(&JsString::from(*frame)))
                .collect(),
        };
        self.working_interval_ms = options
            .as_ref()
            .and_then(|options| options.interval_ms)
            .filter(|interval| *interval > 0)
            .unwrap_or(DEFAULT_PROMPT_INTERVAL_MS);
        self.working_frame = 0;
        self.restart_working_animation();
        self.update_prompt_cell();
        Ok(())
    }

    pub fn get_prompt_position(&self) -> Option<(i64, i64)> {
        self.prompt_position
    }

    pub fn set_screen_origin(&mut self, row: i64, col: i64) {
        self.screen_origin = Some((row, col));
        self.update_prompt_cell_placement();
    }

    pub fn clear_screen_origin(&mut self) {
        self.screen_origin = None;
        self.prompt_cell.clear();
    }

    /// Advance the working animation when `now` reached the next frame deadline.
    pub fn poll_working(&mut self, now: Instant) -> bool {
        let Some(deadline) = self.working_next_frame_at else {
            return false;
        };
        if !self.working || now < deadline {
            return false;
        }
        if self.working_frames.is_empty() {
            self.working_next_frame_at = Some(now + Duration::from_millis(self.working_interval_ms));
            return false;
        }
        self.working_frame = (self.working_frame + 1) % self.working_frames.len();
        self.working_next_frame_at = Some(now + Duration::from_millis(self.working_interval_ms));
        self.update_prompt_cell();
        true
    }

    pub fn working_next_deadline(&self) -> Option<Instant> {
        self.working_next_frame_at
    }

    fn restart_working_animation(&mut self) {
        self.working_next_frame_at = None;
        if !self.working || self.working_frames.len() <= 1 {
            return;
        }
        self.working_next_frame_at = Some(Instant::now() + Duration::from_millis(self.working_interval_ms));
    }

    fn get_working_prompt_frame(&self) -> JsString {
        self.working_frames
            .get(self.working_frame)
            .cloned()
            .unwrap_or_else(|| JsString::from(" "))
    }

    /// The idle `›` prompt, styled on each call so a live theme change recolors it.
    pub(super) fn idle_prompt_text(&self) -> JsString {
        (self.prompt_prefix_fn)(&JsString::from("›"))
    }

    fn get_prompt_text(&self) -> JsString {
        if self.working {
            self.get_working_prompt_frame()
        } else {
            self.idle_prompt_text()
        }
    }

    pub(super) fn render_prompt_for_line(
        &self,
        prompt_prefix_width: usize,
        padding_x: usize,
        visible_line_index: usize,
        row: usize,
    ) -> (JsString, Option<(i64, i64)>) {
        let has_prompt = prompt_prefix_width > 0 && self.scroll_offset + visible_line_index == 0;
        if !has_prompt {
            return (JsString::from(" ".repeat(prompt_prefix_width)), None);
        }
        let prompt_text = self.get_prompt_text();
        let text = prompt_text.clone() + &" ".repeat(prompt_prefix_width.saturating_sub(visible_width(&prompt_text)));
        (text, Some((row as i64, padding_x as i64)))
    }

    pub(super) fn update_prompt_cell_placement(&self) {
        let (Some(position), Some(origin)) = (self.prompt_position, self.screen_origin) else {
            self.prompt_cell.clear();
            return;
        };
        self.prompt_cell.place(origin.0 + position.0, origin.1 + position.1);
    }

    fn update_prompt_cell(&self) {
        self.update_prompt_cell_placement();
        if self.prompt_position.is_none() || self.screen_origin.is_none() {
            return;
        }
        self.prompt_cell.update(&self.get_prompt_text());
    }
}
