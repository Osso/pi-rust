//! Session tree building and the scrollable `SessionList` component.

use super::*;

#[derive(Clone, Debug)]
struct SessionTreeNode {
    session: SessionInfo,
    children: Vec<SessionTreeNode>,
}

#[derive(Clone, Debug)]
struct FlatSessionNode {
    session: SessionInfo,
    depth: usize,
    is_last: bool,
    ancestor_continues: Vec<bool>,
}

fn build_session_tree(sessions: &[SessionInfo]) -> Vec<SessionTreeNode> {
    let mut by_path: HashMap<JsString, usize> = HashMap::new();
    let mut latest_activity: Vec<f64> = sessions.iter().map(|session| session.modified).collect();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); sessions.len()];
    for (index, session) in sessions.iter().enumerate() {
        let session_path = canonicalize(Some(&session.path)).unwrap_or_else(|| session.path.clone());
        by_path.insert(session_path, index);
    }

    let mut roots: Vec<usize> = Vec::new();
    for session in sessions {
        let session_path = canonicalize(Some(&session.path)).unwrap_or_else(|| session.path.clone());
        let index = by_path[&session_path];
        let parent_path = canonicalize(session.parent_session_path.as_ref());
        if let Some(parent_index) = parent_path.and_then(|path| by_path.get(&path).copied()) {
            children[parent_index].push(index);
        } else {
            roots.push(index);
        }
    }

    for root in &roots {
        update_latest_activity(*root, &mut latest_activity, &children);
    }
    for root in &roots {
        sort_nodes(*root, sessions, &latest_activity, &mut children);
    }
    pi_js_compat::array_sort::js_array_sort(&mut roots, |left, right| {
        compare_session_ids(*left, *right, sessions, &latest_activity)
    });
    roots
        .iter()
        .map(|root| materialize(*root, sessions, &children))
        .collect()
}

fn update_latest_activity(index: usize, latest: &mut [f64], children: &[Vec<usize>]) -> f64 {
    let mut activity = latest[index];
    for child in &children[index] {
        let child_activity = update_latest_activity(*child, latest, children);
        activity = if activity.is_nan() || child_activity.is_nan() {
            f64::NAN
        } else {
            activity.max(child_activity)
        };
    }
    latest[index] = activity;
    activity
}

fn sort_nodes(index: usize, sessions: &[SessionInfo], latest: &[f64], children: &mut [Vec<usize>]) {
    let mut node_children = children[index].clone();
    pi_js_compat::array_sort::js_array_sort(&mut node_children, |left, right| {
        compare_session_ids(*left, *right, sessions, latest)
    });
    for child in &node_children {
        sort_nodes(*child, sessions, latest, children);
    }
    children[index] = node_children;
}

fn materialize(index: usize, sessions: &[SessionInfo], children: &[Vec<usize>]) -> SessionTreeNode {
    SessionTreeNode {
        session: sessions[index].clone(),
        children: children[index]
            .iter()
            .map(|child| materialize(*child, sessions, children))
            .collect(),
    }
}

fn compare_session_ids(left: usize, right: usize, sessions: &[SessionInfo], latest_activity: &[f64]) -> f64 {
    let left_named = has_session_name(&sessions[left]);
    let right_named = has_session_name(&sessions[right]);
    if left_named != right_named {
        return if left_named { -1.0 } else { 1.0 };
    }
    latest_activity[right] - latest_activity[left]
}

fn flatten_session_tree(roots: &[SessionTreeNode]) -> Vec<FlatSessionNode> {
    let mut result = Vec::new();
    fn walk(
        node: &SessionTreeNode,
        depth: usize,
        ancestor_continues: &[bool],
        is_last: bool,
        result: &mut Vec<FlatSessionNode>,
    ) {
        result.push(FlatSessionNode {
            session: node.session.clone(),
            depth,
            is_last,
            ancestor_continues: ancestor_continues.to_vec(),
        });
        for (index, child) in node.children.iter().enumerate() {
            let child_is_last = index == node.children.len() - 1;
            let continues = depth > 0 && !is_last;
            let mut child_ancestors = ancestor_continues.to_vec();
            child_ancestors.push(continues);
            walk(child, depth + 1, &child_ancestors, child_is_last, result);
        }
    }
    for (index, root) in roots.iter().enumerate() {
        walk(root, 0, &[], index == roots.len() - 1, &mut result);
    }
    result
}

/// Callbacks fired by the session list.
#[derive(Default)]
pub struct SessionListCallbacks {
    pub on_select: Option<Rc<dyn Fn(JsString)>>,
    pub on_cancel: Option<Rc<dyn Fn()>>,
    pub on_exit: Option<Rc<dyn Fn()>>,
    pub on_toggle_scope: Option<Rc<dyn Fn()>>,
    pub on_toggle_sort: Option<Rc<dyn Fn()>>,
    pub on_toggle_name_filter: Option<Rc<dyn Fn()>>,
    pub on_toggle_path: Option<Rc<dyn Fn(bool)>>,
    pub on_delete_confirmation_change: Option<Rc<dyn Fn(Option<JsString>)>>,
    pub on_delete_session: Option<Rc<dyn Fn(JsString)>>,
    pub on_archive_session: Option<Rc<dyn Fn(JsString)>>,
    pub on_rename_session: Option<Rc<dyn Fn(JsString)>>,
    pub on_error: Option<Rc<dyn Fn(JsString)>>,
}

/// Custom session list component with multi-line items and search.
pub struct SessionList {
    all_sessions: Vec<SessionInfo>,
    filtered_sessions: Vec<FlatSessionNode>,
    selected_index: isize,
    search_input: Input,
    search_submitted: Rc<Cell<bool>>,
    show_cwd: bool,
    sort_mode: SortMode,
    name_filter: NameFilter,
    keybindings: KeybindingsManager,
    show_path: bool,
    confirming_delete_path: Option<JsString>,
    current_session_canonical_path: Option<JsString>,
    max_visible: usize,
    pub callbacks: SessionListCallbacks,
    focused: bool,
}

impl SessionList {
    pub fn new(
        sessions: Vec<SessionInfo>,
        show_cwd: bool,
        sort_mode: SortMode,
        name_filter: NameFilter,
        keybindings: KeybindingsManager,
        current_session_file_path: Option<&JsString>,
    ) -> Self {
        let search_submitted = Rc::new(Cell::new(false));
        let mut search_input = Input::new(InputOptions::default());
        search_input.on_submit = Some(Rc::new({
            let search_submitted = Rc::clone(&search_submitted);
            move |_: &JsString| search_submitted.set(true)
        }));
        let mut list = Self {
            all_sessions: sessions,
            filtered_sessions: Vec::new(),
            selected_index: 0,
            search_input,
            search_submitted,
            show_cwd,
            sort_mode,
            name_filter,
            keybindings,
            show_path: false,
            confirming_delete_path: None,
            current_session_canonical_path: canonicalize(current_session_file_path),
            max_visible: 10,
            callbacks: SessionListCallbacks::default(),
            focused: false,
        };
        list.filter_sessions(&JsString::default());
        list
    }

    fn selected_node(&self) -> Option<&FlatSessionNode> {
        let index = usize::try_from(self.selected_index).ok()?;
        self.filtered_sessions.get(index)
    }

    pub fn get_selected_session_path(&self) -> Option<&JsString> {
        self.selected_node().map(|node| &node.session.path)
    }

    pub fn set_sort_mode(&mut self, sort_mode: SortMode) {
        self.sort_mode = sort_mode;
        let query = self.search_input.get_value().to_owned();
        self.filter_sessions(&query);
    }

    pub fn set_name_filter(&mut self, name_filter: NameFilter) {
        self.name_filter = name_filter;
        let query = self.search_input.get_value().to_owned();
        self.filter_sessions(&query);
    }

    pub fn set_sessions(&mut self, sessions: Vec<SessionInfo>, show_cwd: bool) {
        self.all_sessions = sessions;
        self.show_cwd = show_cwd;
        let query = self.search_input.get_value().to_owned();
        self.filter_sessions(&query);
    }

    pub fn set_confirming_delete_path(&mut self, path: Option<JsString>) {
        self.confirming_delete_path = path.clone();
        if let Some(callback) = &self.callbacks.on_delete_confirmation_change {
            callback(path);
        }
    }

    fn filter_sessions(&mut self, query: &JsString) {
        let trimmed = query.trim();
        let sessions_with_messages: Vec<SessionInfo> = self
            .all_sessions
            .iter()
            .filter(|session| has_session_messages(session))
            .cloned()
            .collect();
        let name_filtered: Vec<SessionInfo> = match self.name_filter {
            NameFilter::All => sessions_with_messages,
            NameFilter::Named => sessions_with_messages.into_iter().filter(has_session_name).collect(),
        };

        if self.sort_mode == SortMode::Threaded && trimmed.is_empty() {
            let roots = build_session_tree(&name_filtered);
            self.filtered_sessions = flatten_session_tree(&roots);
        } else {
            let filtered = filter_and_sort_sessions(&name_filtered, query, self.sort_mode, NameFilter::All);
            self.filtered_sessions = filtered
                .into_iter()
                .map(|session| FlatSessionNode {
                    session,
                    depth: 0,
                    is_last: true,
                    ancestor_continues: Vec::new(),
                })
                .collect();
        }
        self.selected_index = self
            .selected_index
            .min(self.filtered_sessions.len().saturating_sub(1) as isize)
            .max(0);
    }

    fn request_archive_for_selected_session(&self) {
        let Some(selected) = self.selected_node() else {
            return;
        };
        let path = selected.session.path.clone();
        if self.is_current_session_path(&path) {
            if let Some(on_error) = &self.callbacks.on_error {
                on_error("Cannot archive the active session".into());
            }
            return;
        }
        if let Some(callback) = &self.callbacks.on_archive_session {
            callback(path);
        }
    }

    fn start_delete_confirmation_for_selected_session(&mut self) {
        let Some(selected) = self.selected_node() else {
            return;
        };
        if self.is_current_session_path(&selected.session.path) {
            if let Some(on_error) = &self.callbacks.on_error {
                on_error(JsString::from("Cannot delete the currently active session"));
            }
            return;
        }
        let path = selected.session.path.clone();
        self.set_confirming_delete_path(Some(path));
    }

    fn is_current_session_path(&self, path: &JsString) -> bool {
        let Some(current) = &self.current_session_canonical_path else {
            return false;
        };
        canonicalize(Some(path)).unwrap_or_else(|| path.to_owned()) == *current
    }

    fn build_tree_prefix(node: &FlatSessionNode) -> JsString {
        if node.depth == 0 {
            return JsString::default();
        }
        let parts: JsString = JsString::join(
            node.ancestor_continues
                .iter()
                .map(|continues| if *continues { "│  " } else { "   " }),
            "",
        );
        parts + if node.is_last { "└─ " } else { "├─ " }
    }

    pub fn handle_input(&mut self, key_data: &JsString) {
        let keybindings = get_keybindings();
        if self.confirming_delete_path.is_some() {
            self.handle_delete_confirmation_input(&keybindings, key_data);
        } else if !self.handle_session_action_key(&keybindings, key_data) {
            self.handle_list_key(&keybindings, key_data);
        }
    }

    /// While a delete awaits confirmation, only confirm and cancel act; other keys are ignored.
    fn handle_delete_confirmation_input(
        &mut self,
        keybindings: &pi_tui::keybindings::KeybindingsManager,
        key_data: &JsString,
    ) {
        if keybindings.matches(key_data, "tui.select.confirm") {
            if let Some(path) = self.confirming_delete_path.take() {
                self.set_confirming_delete_path(None);
                if let Some(on_delete) = &self.callbacks.on_delete_session {
                    on_delete(path);
                }
            }
        } else if keybindings.matches(key_data, "tui.select.cancel") {
            self.set_confirming_delete_path(None);
        }
    }

    /// Scope, sort, filter, path and session-mutation keys; returns whether the key was handled.
    fn handle_session_action_key(
        &mut self,
        keybindings: &pi_tui::keybindings::KeybindingsManager,
        key_data: &JsString,
    ) -> bool {
        if self.handle_view_toggle(keybindings, key_data) {
            return true;
        }
        if keybindings.matches(key_data, "app.session.togglePath") {
            self.toggle_path();
        } else if keybindings.matches(key_data, "app.session.archive") {
            self.request_archive_for_selected_session();
        } else if keybindings.matches(key_data, "app.session.delete") {
            self.start_delete_confirmation_for_selected_session();
        } else if keybindings.matches(key_data, "app.session.rename") {
            self.request_rename_for_selected_session();
        } else if keybindings.matches(key_data, "app.session.deleteNoninvasive") {
            if self.search_input.get_value().is_empty() {
                self.start_delete_confirmation_for_selected_session();
            } else {
                self.handle_search_input(key_data);
            }
        } else {
            return false;
        }
        true
    }

    fn handle_view_toggle(&self, keybindings: &pi_tui::keybindings::KeybindingsManager, key_data: &JsString) -> bool {
        let callback = if keybindings.matches(key_data, "tui.input.tab") {
            &self.callbacks.on_toggle_scope
        } else if keybindings.matches(key_data, "app.session.toggleSort") {
            &self.callbacks.on_toggle_sort
        } else if self.keybindings.matches(key_data, "app.session.toggleNamedFilter") {
            &self.callbacks.on_toggle_name_filter
        } else {
            return false;
        };
        if let Some(callback) = callback {
            callback();
        }
        true
    }

    fn toggle_path(&mut self) {
        self.show_path = !self.show_path;
        if let Some(callback) = &self.callbacks.on_toggle_path {
            callback(self.show_path);
        }
    }

    fn request_rename_for_selected_session(&self) {
        if let Some(selected) = self.selected_node()
            && let Some(callback) = &self.callbacks.on_rename_session
        {
            callback(selected.session.path.clone());
        }
    }

    /// Selection movement, confirm/cancel, and search typing.
    fn handle_list_key(&mut self, keybindings: &pi_tui::keybindings::KeybindingsManager, key_data: &JsString) {
        let last_index = self.filtered_sessions.len() as isize - 1;
        if keybindings.matches(key_data, "tui.select.up") {
            self.selected_index = (self.selected_index - 1).max(0);
        } else if keybindings.matches(key_data, "tui.select.down") {
            self.selected_index = (self.selected_index + 1).min(last_index);
        } else if keybindings.matches(key_data, "tui.select.pageUp") {
            self.selected_index = (self.selected_index - self.max_visible as isize).max(0);
        } else if keybindings.matches(key_data, "tui.select.pageDown") {
            self.selected_index = (self.selected_index + self.max_visible as isize).min(last_index);
        } else if keybindings.matches(key_data, "tui.select.confirm") {
            if let Some(selected) = self.selected_node()
                && let Some(on_select) = &self.callbacks.on_select
            {
                on_select(selected.session.path.clone());
            }
        } else if keybindings.matches(key_data, "tui.select.cancel") {
            if let Some(on_cancel) = &self.callbacks.on_cancel {
                on_cancel();
            }
        } else {
            self.handle_search_input(key_data);
        }
    }

    /// Selects the highlighted session before refiltering the list.
    fn handle_search_input(&mut self, key_data: &JsString) {
        self.search_input.handle_input(key_data);
        if self.search_submitted.take()
            && let Some(selected) = self.selected_node()
            && let Some(on_select) = &self.callbacks.on_select
        {
            on_select(selected.session.path.clone());
        }
        let query = self.search_input.get_value().to_owned();
        self.filter_sessions(&query);
    }
}

/// Columns left for the session title after the cursor, tree prefix and details, never below 10.
fn message_width_budget(width: usize, prefix_width: usize, details_width: usize) -> usize {
    let right_width = details_width + 2;
    let available_for_message = (width as isize)
        .saturating_sub(2)
        .saturating_sub(prefix_width as isize)
        .saturating_sub(right_width as isize);
    available_for_message.max(10) as usize
}

impl SessionList {
    fn render_session_details(
        &self,
        session: &SessionInfo,
        now: i64,
    ) -> Result<JsString, pi_js_compat::node_error::NativeNodeError> {
        let age = format_session_date(session.modified, now);
        let message_count = session.message_count.to_string();
        let mut right_part = js_format!("{} {}", message_count, age);
        if self.show_cwd && !session.cwd.is_empty() {
            right_part = js_format!("{} {}", shorten_path(&session.cwd)?, right_part);
        }
        if self.show_path {
            right_part = js_format!("{} {}", shorten_path(&session.path)?, right_part);
        }
        Ok(pi_tui::utils::blank_control_characters(&right_part))
    }

    fn render_session_row(
        &self,
        node: &FlatSessionNode,
        index: usize,
        width: usize,
        now: i64,
    ) -> Result<JsString, pi_js_compat::node_error::NativeNodeError> {
        let session = &node.session;
        let is_selected = index as isize == self.selected_index;
        let is_confirming_delete = Some(session.path.clone()) == self.confirming_delete_path;
        let prefix = Self::build_tree_prefix(node);
        let display_text = session.name.clone().unwrap_or_else(|| session.first_message.clone());
        let normalized_message = pi_tui::utils::blank_control_characters(&display_text).trim();
        let right_part = self.render_session_details(session, now)?;
        let cursor = if is_selected {
            with_theme(|theme| theme.fg(ThemeColor::Accent, "› "))
        } else {
            JsString::from("  ")
        };
        let available_for_message = message_width_budget(width, visible_width(&prefix), visible_width(&right_part));
        let truncated_message = truncate(&normalized_message, available_for_message, "…");
        let message_color = self.session_message_color(session, is_confirming_delete);
        let mut styled_message = message_color.map_or_else(
            || truncated_message.clone(),
            |color| with_theme(|theme| theme.fg(color, &truncated_message)),
        );
        if is_selected {
            styled_message = with_theme(|theme| theme.bold(&styled_message));
        }
        let left_part = cursor + &with_theme(|theme| theme.fg(ThemeColor::Dim, &prefix)) + &styled_message;
        Ok(Self::finish_session_row(
            left_part,
            &right_part,
            width,
            is_selected,
            is_confirming_delete,
        ))
    }

    /// Error while confirming deletion, accent for the current session, warning for named sessions.
    fn session_message_color(&self, session: &SessionInfo, is_confirming_delete: bool) -> Option<ThemeColor> {
        let has_name = session.name.as_ref().is_some_and(|name| !name.is_empty());
        if is_confirming_delete {
            Some(ThemeColor::Error)
        } else if self.is_current_session_path(&session.path) {
            Some(ThemeColor::Accent)
        } else if has_name {
            Some(ThemeColor::Warning)
        } else {
            None
        }
    }

    fn finish_session_row(
        left_part: JsString,
        right_part: &JsString,
        width: usize,
        is_selected: bool,
        is_confirming_delete: bool,
    ) -> JsString {
        let left_width = visible_width(&left_part);
        let spacing = width
            .saturating_sub(left_width)
            .saturating_sub(visible_width(right_part))
            .max(1);
        let styled_right = with_theme(|theme| {
            theme.fg(
                if is_confirming_delete {
                    ThemeColor::Error
                } else {
                    ThemeColor::Dim
                },
                right_part,
            )
        });
        let mut line = left_part + &" ".repeat(spacing) + &styled_right;
        if is_selected {
            line = with_theme(|theme| theme.bg(ThemeBg::SelectedBg, &line));
        }
        truncate(&line, width, "...")
    }

    fn render_rows(&mut self, width: usize) -> Result<Vec<JsString>, pi_js_compat::node_error::NativeNodeError> {
        let mut lines = Vec::new();
        lines.extend(self.search_input.render(width));
        lines.push(JsString::default());

        if self.filtered_sessions.is_empty() {
            let empty_message = self.empty_list_message();
            lines.push(with_theme(|theme| {
                theme.fg(ThemeColor::Muted, truncate(&empty_message, width, "…"))
            }));
            return Ok(lines);
        }

        let start_index = (self.selected_index - (self.max_visible / 2) as isize)
            .min(self.filtered_sessions.len() as isize - self.max_visible as isize)
            .max(0) as usize;
        let end_index = (start_index + self.max_visible).min(self.filtered_sessions.len());
        let now = now_millis();

        for index in start_index..end_index {
            lines.push(self.render_session_row(&self.filtered_sessions[index], index, width, now)?);
        }

        if start_index > 0 || end_index < self.filtered_sessions.len() {
            let scroll_text = js_format!(
                "  ({}/{})",
                (self.selected_index + 1) as i64,
                self.filtered_sessions.len()
            );
            lines.push(with_theme(|theme| {
                theme.fg(ThemeColor::Muted, truncate(&scroll_text, width, ""))
            }));
        }

        Ok(lines)
    }
}

impl Component for SessionList {
    fn handle_input(&mut self, data: &JsString) {
        SessionList::handle_input(self, data);
    }

    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }

    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.render_rows(width)
            .unwrap_or_else(|error| crate::utils::uncaught::throw_native_uncaught(error))
    }

    fn wants_input(&self) -> bool {
        true
    }

    fn invalidate(&mut self) {}

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

impl Focusable for SessionList {
    fn focused(&self) -> bool {
        self.focused
    }

    fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        self.search_input.set_focused(focused);
    }
}

impl SessionList {
    /// Why the list is empty: an unusable search, a search without matches, or no sessions in scope.
    fn empty_list_message(&self) -> JsString {
        let query = self.search_input.get_value();
        if !query.trim().is_empty() {
            if let Some(error) = parse_search_query(query).error {
                return js_format!("  Invalid search: {}", error);
            }
            return JsString::from("  No sessions match the search.");
        }
        if self.name_filter == NameFilter::Named {
            let toggle_key = key_text("app.session.toggleNamedFilter");
            return if self.show_cwd {
                js_format!("  No named sessions found. Press {} to show all.", toggle_key)
            } else {
                js_format!(
                    "  No named sessions in current folder. Press {} to show all, or Tab to view all.",
                    toggle_key
                )
            };
        }
        if self.show_cwd {
            JsString::from("  No sessions found")
        } else {
            JsString::from("  No sessions in current folder. Press Tab to view all.")
        }
    }
}
