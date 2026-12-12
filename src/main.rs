//! Dayflow v0.3
//!
//! Rust + egui desktop workspace with local-first SQLite storage, optional
//! Cloud Firestore sync for Tasks and Boards, and a 30-second polling reminder
//! worker that fires native Windows toast notifications. v0.3 adds Calendar,
//! Boards, Notes, Money, Routines, and a Notification settings panel.

mod credentials;
mod db;
mod firebase;
mod reminders;

use chrono::{Datelike, Local, NaiveDate, TimeZone, Timelike, Utc};
use std::sync::mpsc::{channel, Receiver, Sender};

const BG: Color32 = Color32::from_rgb(12, 18, 30);
const SIDEBAR: Color32 = Color32::from_rgb(15, 23, 38);
const PANEL: Color32 = Color32::from_rgb(22, 32, 50);
const PANEL_ALT: Color32 = Color32::from_rgb(27, 40, 61);
const BLUE: Color32 = Color32::from_rgb(59, 130, 246);
const MUTED: Color32 = Color32::from_rgb(148, 163, 184);
const WHITE: Color32 = Color32::from_rgb(241, 245, 249);
const GREEN: Color32 = Color32::from_rgb(52, 211, 153);
const RED: Color32 = Color32::from_rgb(248, 113, 113);
const FIELD_BG: Color32 = Color32::from_rgb(13, 22, 36);
const STROKE_W: f32 = 1.0;
const SIDEBAR_WIDTH: f32 = 224.0;

use eframe::egui::{self, Align, Color32, FontId, Layout, RichText, Stroke, Vec2};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Calendar,
    Tasks,
    Boards,
    Notes,
    Money,
    Routines,
    Account,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::Overview => "Overview",
            Page::Calendar => "Calendar",
            Page::Tasks => "Tasks",
            Page::Boards => "Boards",
            Page::Notes => "Notes",
            Page::Money => "Money",
            Page::Routines => "Routines",
            Page::Account => "Account",
        }
    }
    fn description(self) -> &'static str {
        match self {
            Page::Overview => "A clear view of what matters today.",
            Page::Calendar => "Plan your days, weeks, and months.",
            Page::Tasks => "Keep track of the things you need to do.",
            Page::Boards => "Move work forward, one step at a time.",
            Page::Notes => "Capture thoughts and keep useful information.",
            Page::Money => "Keep a simple record of your money.",
            Page::Routines => "Build consistency with everyday routines.",
            Page::Account => "Sign in, sign out, and choose what Dayflow notifies you about.",
        }
    }
}

#[derive(Debug, Clone)]
enum SyncMessage {
    Flush,
    SessionChanged,
    Result {
        task_id: i64,
        outcome: Result<(), String>,
    },
    BoardResult {
        board_id: i64,
        outcome: Result<(), String>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AuthMode {
    SignIn,
    SignUp,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MoneyKind {
    Income,
    Expense,
}

struct AuthForm {
    email: String,
    password: String,
    mode: AuthMode,
    in_flight: bool,
}

struct AccountState {
    form: AuthForm,
    session: Option<firebase::AuthSession>,
    last_error: Option<String>,
    last_status: Option<String>,
}

impl AccountState {
    fn new(last_email: String) -> Self {
        AccountState {
            form: AuthForm {
                email: last_email,
                password: String::new(),
                mode: AuthMode::SignIn,
                in_flight: false,
            },
            session: None,
            last_error: None,
            last_status: None,
        }
    }
}

struct OverviewDraft {
    title: String,
    schedule_enabled: bool,
    date: String,
    time: String,
}

impl OverviewDraft {
    fn new() -> Self {
        OverviewDraft {
            title: String::new(),
            schedule_enabled: false,
            date: String::new(),
            time: String::new(),
        }
    }
}

struct CalendarState {
    year: i32,
    month: u32,
    cached_tasks: Vec<db::Task>,
    last_loaded: (i32, u32),
    draft_title: String,
    draft_date: String,
    draft_time: String,
    draft_schedule_enabled: bool,
}

impl CalendarState {
    fn new() -> Self {
        let today = Local::now().date_naive();
        CalendarState {
            year: today.year(),
            month: today.month(),
            cached_tasks: Vec::new(),
            last_loaded: (-1, 0),
            draft_title: String::new(),
            draft_date: today.format("%Y-%m-%d").to_string(),
            draft_time: String::new(),
            draft_schedule_enabled: false,
        }
    }

    fn ensure_loaded(&mut self, store: &db::Store) -> Result<(), String> {
        if self.last_loaded != (self.year, self.month) {
            self.cached_tasks = store.tasks_for_calendar_month(self.year, self.month)?;
            self.last_loaded = (self.year, self.month);
        }
        Ok(())
    }
}

struct BoardsState {
    boards: Vec<db::Board>,
    active_board: Option<i64>,
    columns: Vec<db::BoardColumn>,
    cards_by_column: std::collections::HashMap<i64, Vec<db::BoardCard>>,
    new_board_name: String,
    new_column_name: String,
    /// Card currently open in the inline editor.
    editing_card: Option<i64>,
    editing_title: String,
    editing_body: String,
    /// Column currently open in the inline rename box.
    renaming_column: Option<i64>,
    rename_column_text: String,
    /// Board currently open in the inline rename box.
    renaming_board: Option<i64>,
    rename_board_text: String,
    /// Boards with local changes the sync worker has not pushed yet.
    pending_board_count: usize,
}

impl BoardsState {
    fn new() -> Self {
        BoardsState {
            boards: Vec::new(),
            active_board: None,
            columns: Vec::new(),
            cards_by_column: std::collections::HashMap::new(),
            new_board_name: String::new(),
            new_column_name: String::new(),
            editing_card: None,
            editing_title: String::new(),
            editing_body: String::new(),
            renaming_column: None,
            rename_column_text: String::new(),
            renaming_board: None,
            rename_board_text: String::new(),
            pending_board_count: 0,
        }
    }

    fn reload_boards(&mut self, store: &db::Store) -> Result<(), String> {
        self.boards = store.list_boards()?;
        self.pending_board_count = store.pending_board_count();
        if let Some(active) = self.active_board {
            if !self.boards.iter().any(|board| board.id == active) {
                self.active_board = None;
                self.columns.clear();
                self.cards_by_column.clear();
            }
        }
        Ok(())
    }

    fn open_board(&mut self, store: &db::Store, board_id: i64) -> Result<(), String> {
        self.active_board = Some(board_id);
        self.columns = store.list_columns(board_id)?;
        self.cards_by_column.clear();
        for column in &self.columns {
            let cards = store.list_cards(column.id)?;
            self.cards_by_column.insert(column.id, cards);
        }
        self.new_column_name.clear();
        self.editing_card = None;
        self.renaming_column = None;
        Ok(())
    }

    fn begin_edit_card(&mut self, card: &db::BoardCard) {
        self.editing_card = Some(card.id);
        self.editing_title = card.title.clone();
        self.editing_body = card.body.clone();
    }
}

struct NotesState {
    notes: Vec<db::NoteRow>,
    selected: Option<i64>,
    draft_body: String,
    /// Inline rename box state.
    renaming: Option<i64>,
    rename_text: String,
    /// Folder that new items should be created inside.
    current_folder: Option<i64>,
    /// Items living directly inside `current_folder`.
    folder_children: Vec<db::NoteRow>,
}

impl NotesState {
    fn new() -> Self {
        NotesState {
            notes: Vec::new(),
            selected: None,
            draft_body: String::new(),
            renaming: None,
            rename_text: String::new(),
            current_folder: None,
            folder_children: Vec::new(),
        }
    }

    fn reload(&mut self, store: &db::Store) -> Result<(), String> {
        self.notes = store.list_all_notes()?;
        if let Some(selected) = self.selected {
            if !self.notes.iter().any(|note| note.id == selected) {
                self.selected = None;
                self.draft_body.clear();
            }
        }
        self.folder_children = store.list_notes(self.current_folder)?;
        Ok(())
    }
}

struct MoneyState {
    transactions: Vec<db::Transaction>,
    kind: MoneyKind,
    amount_input: String,
    category: String,
    note: String,
    occurred_date: String,
}

impl MoneyState {
    fn new() -> Self {
        MoneyState {
            transactions: Vec::new(),
            kind: MoneyKind::Expense,
            amount_input: String::new(),
            category: String::new(),
            note: String::new(),
            occurred_date: Local::now().date_naive().format("%Y-%m-%d").to_string(),
        }
    }

    fn reload(&mut self, store: &db::Store) -> Result<(), String> {
        self.transactions = store.list_transactions()?;
        Ok(())
    }
}

struct RoutinesState {
    rows: Vec<db::RoutineRow>,
    new_name: String,
}

impl RoutinesState {
    fn new() -> Self {
        RoutinesState {
            rows: Vec::new(),
            new_name: String::new(),
        }
    }
    fn reload(&mut self, store: &db::Store) -> Result<(), String> {
        self.rows = store.list_routines_with_today()?;
        Ok(())
    }
}

struct NotificationPrefsDraft {
    enabled: bool,
    lead_minutes_input: String,
    quiet_from: String,
    quiet_to: String,
}

impl NotificationPrefsDraft {
    fn from(prefs: &db::NotificationPrefs) -> Self {
        NotificationPrefsDraft {
            enabled: prefs.enabled,
            lead_minutes_input: prefs.lead_minutes.to_string(),
            quiet_from: prefs.quiet_from.clone().unwrap_or_default(),
            quiet_to: prefs.quiet_to.clone().unwrap_or_default(),
        }
    }
}

struct DayflowApp {
    page: Page,
    store: StoreHandle,
    tasks: Vec<db::Task>,
    overview_draft: OverviewDraft,
    notification_status: Option<String>,
    account: AccountState,
    notification_prefs: db::NotificationPrefs,
    notification_prefs_draft: NotificationPrefsDraft,
    calendar: CalendarState,
    boards: BoardsState,
    notes: NotesState,
    money: MoneyState,
    routines: RoutinesState,
    sync_tx: Sender<SyncMessage>,
    sync_results: Receiver<SyncMessage>,
}

enum StoreHandle {
    Disk(db::Store),
    Memory(db::Store, String),
}

impl StoreHandle {
    fn as_store(&self) -> &db::Store {
        match self {
            StoreHandle::Disk(s) => s,
            StoreHandle::Memory(s, _) => s,
        }
    }
    fn last_error(&self) -> Option<&str> {
        match self {
            StoreHandle::Disk(_) => None,
            StoreHandle::Memory(_, message) => Some(message.as_str()),
        }
    }
}

impl DayflowApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_theme(&cc.egui_ctx);

        let (store, last_email) = match db::Store::open() {
            Ok(s) => {
                let email = s.last_email().unwrap_or_default();
                (StoreHandle::Disk(s), email)
            }
            Err(error) => (
                StoreHandle::Memory(db::Store::in_memory(), error),
                String::new(),
            ),
        };

        let tasks = store
            .as_store()
            .load_tasks()
            .unwrap_or_default();
        let prefs = store.as_store().load_notification_prefs();

        let (sync_tx, sync_results) = channel::<SyncMessage>();
        let mut app = DayflowApp {
            page: Page::Overview,
            store,
            tasks,
            overview_draft: OverviewDraft::new(),
            notification_status: None,
            account: AccountState::new(last_email),
            notification_prefs: prefs.clone(),
            notification_prefs_draft: NotificationPrefsDraft::from(&prefs),
            calendar: CalendarState::new(),
            boards: BoardsState::new(),
            notes: NotesState::new(),
            money: MoneyState::new(),
            routines: RoutinesState::new(),
            sync_tx,
            sync_results,
        };

        let _ = app.boards.reload_boards(app.store.as_store());
        let _ = app.notes.reload(app.store.as_store());
        let _ = app.money.reload(app.store.as_store());
        let _ = app.routines.reload(app.store.as_store());

        // Best-effort: surface a recent session from the OS credential store
        // so the sidebar reflects "Cloud sync" without the user re-authenticating.
        if let Ok(Some(session)) = credentials::load(None) {
            app.account.session = Some(session);
        }

        app.request_sync_flush();
        app
    }

    fn reload_tasks(&mut self) {
        match self.store.as_store().load_tasks() {
            Ok(tasks) => self.tasks = tasks,
            Err(error) => self.notification_status = Some(format!("Could not load tasks: {error}")),
        }
    }

    fn add_task_from_form(&mut self) {
        let title = self.overview_draft.title.trim().to_owned();
        if title.is_empty() {
            return;
        }
        let (due_at, reminder_at) = schedule_strings(
            self.overview_draft.schedule_enabled,
            &self.overview_draft.date,
            &self.overview_draft.time,
            self.notification_prefs.lead_minutes,
        );
        match self
            .store
            .as_store()
            .add_task(&title, due_at.as_deref(), reminder_at.as_deref())
        {
            Ok(_) => {
                self.overview_draft.title.clear();
                self.reload_tasks();
                self.request_sync_flush();
            }
            Err(error) => self.notification_status = Some(format!("Could not save task: {error}")),
        }
    }

    fn set_task_done(&mut self, id: i64, done: bool) {
        if let Err(error) = self.store.as_store().set_done(id, done) {
            self.notification_status = Some(format!("Could not update task: {error}"));
            return;
        }
        self.reload_tasks();
        self.request_sync_flush();
    }

    fn request_sync_flush(&self) {
        let _ = self.sync_tx.send(SyncMessage::Flush);
    }

    fn handle_sync_results(&mut self) {
        while let Ok(message) = self.sync_results.try_recv() {
            self.apply_sync_message(message);
        }
    }

    fn apply_sync_message(&mut self, message: SyncMessage) {
        match message {
            SyncMessage::Flush | SyncMessage::SessionChanged => {}
            SyncMessage::BoardResult { board_id, outcome } => match outcome {
                Ok(()) => {
                    if let Err(error) = self.store.as_store().mark_board_synced(board_id) {
                        self.notification_status =
                            Some(format!("Board saved but not marked synced: {error}"));
                    } else {
                        self.boards.pending_board_count =
                            self.store.as_store().pending_board_count();
                    }
                }
                Err(message) => self.notification_status = Some(message),
            },
            SyncMessage::Result { task_id, outcome } => match outcome {
                Ok(()) => {
                    if task_id == 0 {
                        self.handle_sign_in_completed(true, String::new());
                    } else if let Err(error) = self.store.as_store().mark_synced(task_id) {
                        self.notification_status = Some(format!(
                            "Saved locally but could not mark task as synced: {error}"
                        ));
                    } else {
                        self.reload_tasks();
                    }
                }
                Err(message) => {
                    if task_id == 0 {
                        // Auth-flow failure.
                        self.handle_sign_in_completed(false, message);
                    } else {
                        self.notification_status = Some(message);
                    }
                }
            },
        }
    }

    fn begin_sign_in(&mut self) {
        if self.account.form.in_flight {
            return;
        }
        let email = self.account.form.email.trim().to_owned();
        let password = self.account.form.password.clone();
        let mode = self.account.form.mode;
        if email.is_empty() || password.is_empty() {
            self.account.last_error = Some("Enter an email address and a password.".to_string());
            return;
        }
        self.account.form.in_flight = true;
        self.account.last_error = None;

        let tx = self.sync_tx.clone();
        std::thread::spawn(move || {
            let outcome = match firebase::client() {
                Ok(client) => match mode {
                    AuthMode::SignIn => {
                        firebase::sign_in(&firebase::CONFIG, &client, &email, &password)
                    }
                    AuthMode::SignUp => {
                        firebase::sign_up(&firebase::CONFIG, &client, &email, &password)
                    }
                },
                Err(error) => Err(error),
            };
            match outcome {
                Ok(session) => {
                    let _ = credentials::save(&session);
                    let _ = tx.send(SyncMessage::SessionChanged);
                    let _ = tx.send(SyncMessage::Result {
                        task_id: 0,
                        outcome: Ok(()),
                    });
                }
                Err(message) => {
                    let _ = tx.send(SyncMessage::Result {
                        task_id: 0,
                        outcome: Err(message),
                    });
                }
            }
        });
    }

    fn handle_sign_in_completed(&mut self, succeeded: bool, message: String) {
        self.account.form.in_flight = false;
        if succeeded {
            match credentials::load(None) {
                Ok(Some(session)) => {
                    self.account.session = Some(session.clone());
                    self.account.last_status =
                        Some(format!("Signed in as {}", session.email));
                    self.account.last_error = None;
                    self.account.form.password.clear();
                    let _ = self.store.as_store().set_last_email(&session.email);
                }
                _ => {
                    self.account.last_error =
                        Some("Signed in but no session was stored.".to_string());
                }
            }
        } else {
            self.account.last_error = Some(message);
        }
    }

    fn sign_out(&mut self) {
        if let Some(session) = self.account.session.as_ref() {
            let _ = credentials::clear(&session.uid);
        }
        self.account.session = None;
        self.account.last_status = Some("Signed out.".to_string());
        self.account.last_error = None;
        let _ = self.sync_tx.send(SyncMessage::SessionChanged);
    }

    fn save_notification_prefs(&mut self) -> Result<(), String> {
        let lead_minutes: i64 = if self.notification_prefs_draft.lead_minutes_input.trim().is_empty() {
            0
        } else {
            self.notification_prefs_draft
                .lead_minutes_input
                .trim()
                .parse()
                .map_err(|_| "Lead minutes must be a whole number.".to_string())?
        };
        let quiet_from = if self.notification_prefs_draft.quiet_from.trim().is_empty() {
            None
        } else {
            validate_hhmm(&self.notification_prefs_draft.quiet_from)?;
            Some(self.notification_prefs_draft.quiet_from.trim().to_string())
        };
        let quiet_to = if self.notification_prefs_draft.quiet_to.trim().is_empty() {
            None
        } else {
            validate_hhmm(&self.notification_prefs_draft.quiet_to)?;
            Some(self.notification_prefs_draft.quiet_to.trim().to_string())
        };
        let new_prefs = db::NotificationPrefs {
            enabled: self.notification_prefs_draft.enabled,
            lead_minutes,
            quiet_from,
            quiet_to,
        };
        self.store.as_store().save_notification_prefs(&new_prefs)?;
        self.notification_prefs = new_prefs;
        self.notification_status = Some("Notification preferences saved.".to_string());
        Ok(())
    }

    fn send_test_notification(&mut self) {
        #[cfg(target_os = "windows")]
        {
            use winrt_notification::Toast;
            match Toast::new(Toast::POWERSHELL_APP_ID)
                .title("Dayflow notifications are working")
                .text1("You'll see reminders from Dayflow here.")
                .show()
            {
                Ok(()) => self.notification_status = Some("Test notification sent.".to_string()),
                Err(error) => {
                    self.notification_status = Some(format!("Notification failed: {error:?}"))
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            self.notification_status = Some(
                "Native desktop notifications are currently supported on Windows only.".to_string(),
            );
        }
    }

    // ------------------------------- Sidebar / Topbar
    fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("sidebar")
            .exact_width(SIDEBAR_WIDTH)
            .resizable(false)
            .frame(egui::Frame::new().fill(SIDEBAR).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("D")
                            .font(FontId::proportional(22.0))
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.label(
                        RichText::new("Dayflow")
                            .font(FontId::proportional(21.0))
                            .strong()
                            .color(WHITE),
                    );
                });
                ui.add_space(8.0);
                ui.label(RichText::new("PERSONAL WORKSPACE").size(10.0).strong().color(MUTED));
                ui.add_space(18.0);

                let signed_in = self.account.session.is_some();
                let reminders_on = self.notification_prefs.enabled;
                let items = [
                    (Page::Overview, "\u{2302}", "Overview"),
                    (Page::Calendar, "\u{25A6}", "Calendar"),
                    (Page::Tasks, "\u{2713}", "Tasks"),
                    (Page::Boards, "\u{25A4}", "Boards"),
                    (Page::Notes, "\u{25A7}", "Notes"),
                    (Page::Money, "$", "Money"),
                    (Page::Routines, "\u{21BB}", "Routines"),
                    (Page::Account, "\u{1F511}", "Account"),
                ];
                for (page, icon, label) in items {
                    let selected = self.page == page;
                    let fill = if selected { Color32::from_rgb(34, 61, 112) } else { SIDEBAR };
                    let text_color = if selected { Color32::WHITE } else { MUTED };
                    let badge = match page {
                        Page::Account if signed_in => " \u{25CF}",
                        Page::Account if !reminders_on => " \u{25CB}",
                        _ => "",
                    };
                    let button = egui::Button::new(
                        RichText::new(format!("{icon}    {label}{badge}")).size(14.0).color(text_color),
                    )
                    .fill(fill)
                    .stroke(Stroke::NONE)
                    .corner_radius(egui::CornerRadius::same(8))
                    .min_size(Vec2::new(SIDEBAR_WIDTH - 40.0, 39.0));
                    if ui.add(button).clicked() {
                        self.page = page;
                    }
                    ui.add_space(3.0);
                }

                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.separator();
                    ui.horizontal(|ui| {
                        let label = if signed_in {
                            "Cloud sync"
                        } else if reminders_on {
                            "Local + reminders"
                        } else {
                            "Local mode"
                        };
                        let dot = if signed_in {
                            GREEN
                        } else if reminders_on {
                            Color32::from_rgb(105, 155, 255)
                        } else {
                            Color32::from_rgb(245, 184, 72)
                        };
                        ui.label(RichText::new("\u{25CF}").color(dot));
                        ui.label(RichText::new(label).size(12.0).color(MUTED));
                    });
                });
            });
    }

    fn topbar(&self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("topbar")
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(26, 17)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(self.page.title()).size(18.0).strong().color(WHITE));
                    ui.label(
                        RichText::new(self.page.description())
                            .size(12.0)
                            .color(MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let status_text = if self.account.session.is_some() {
                            "Cloud sync"
                        } else if self.notification_prefs.enabled {
                            "Local + reminders"
                        } else {
                            "Local mode"
                        };
                        ui.label(RichText::new(format!("\u{25CF}  {status_text}")).size(12.0).color(MUTED));
                        ui.add_space(16.0);
                        let date = Local::now().format("%A, %B %-d").to_string();
                        ui.label(RichText::new(date).size(12.0).color(MUTED));
                    });
                });
            });
    }

    // -------------------------------------------------------------- Overview
    fn overview(&mut self, ui: &mut egui::Ui) {
        let now = Local::now();
        let hour = now.hour();
        let greeting = if hour < 12 {
            "Good morning."
        } else if hour < 18 {
            "Good afternoon."
        } else {
            "Good evening."
        };

        ui.label(RichText::new(greeting).size(29.0).strong().color(WHITE));
        ui.add_space(5.0);
        ui.label(
            RichText::new("Here's what's happening in your workspace.")
                .size(14.0)
                .color(MUTED),
        );
        ui.add_space(18.0);

        if let Some(session) = &self.account.session {
            panel(ui, "Cloud sync", |ui| {
                ui.label(
                    RichText::new(format!("Signed in as {}", session.email))
                        .size(13.0)
                        .color(WHITE),
                );
                ui.add_space(6.0);
                let pending = self.tasks.iter().filter(|task| !task.synced).count();
                let label = if pending == 0 {
                    "Everything is up to date in Firestore.".to_string()
                } else {
                    format!("{pending} task{} waiting to sync.", if pending == 1 { "" } else { "s" })
                };
                ui.label(RichText::new(label).size(12.0).color(MUTED));
            });
            ui.add_space(14.0);
        } else {
            panel(ui, "Sign in to sync", |ui| {
                ui.label(
                    RichText::new(
                        "Your tasks live on this device. Sign in to keep them in sync across devices and browsers.",
                    )
                    .size(12.5)
                    .color(MUTED),
                );
                ui.add_space(10.0);
                if ui.add(primary_button("Open Account")).clicked() {
                    self.page = Page::Account;
                }
            });
            ui.add_space(14.0);
        }

        panel(ui, "Reminders & notifications", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(
                        "Schedule tasks with a date and time, and Dayflow will fire a Windows toast when they're due.",
                    )
                    .size(12.0)
                    .color(MUTED),
                );
            });
            ui.add_space(8.0);
            let status = if self.notification_prefs.enabled {
                format!(
                    "Notifications are on. Default lead time: {} minute{}.",
                    self.notification_prefs.lead_minutes,
                    if self.notification_prefs.lead_minutes == 1 { "" } else { "s" }
                )
            } else {
                "Notifications are paused.".to_string()
            };
            ui.label(RichText::new(status).size(12.0).color(GREEN));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(primary_button("Send test notification")).clicked() {
                    self.send_test_notification();
                }
                if ui
                    .add(egui::Button::new(
                        RichText::new("Notification settings").color(Color32::WHITE),
                    )
                    .fill(PANEL_ALT)
                    .stroke(Stroke::NONE)
                    .corner_radius(egui::CornerRadius::same(7)))
                    .clicked()
                {
                    self.page = Page::Account;
                }
            });
            if let Some(status) = &self.notification_status {
                ui.add_space(6.0);
                ui.label(RichText::new(status).size(11.0).color(GREEN));
            }
        });

        ui.add_space(18.0);

        let total = self.tasks.len();
        let completed = self.tasks.iter().filter(|task| task.done).count();
        let pending = total.saturating_sub(completed);
        let synced = self.tasks.iter().filter(|task| task.synced).count();
        ui.columns(3, |columns| {
            stat_card(&mut columns[0], "Open tasks", &pending.to_string(), "Things still to do");
            stat_card(&mut columns[1], "Completed", &completed.to_string(), "Tasks checked off");
            stat_card(&mut columns[2], "Synced", &synced.to_string(), "Pushed to the cloud");
        });

        ui.add_space(22.0);
        ui.columns(2, |columns| {
            panel(&mut columns[0], "Quick task", |ui| {
                ui.horizontal(|ui| {
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut self.overview_draft.title)
                            .hint_text("Add a task...")
                            .desired_width(f32::INFINITY),
                    );
                    let add = ui.add_sized([62.0, 30.0], primary_button("Add"));
                    if add.clicked()
                        || (response.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        self.add_task_from_form();
                    }
                });
                ui.add_space(8.0);
                schedule_form(ui, &mut self.overview_draft.schedule_enabled,
                              &mut self.overview_draft.date,
                              &mut self.overview_draft.time);
                ui.add_space(10.0);
                if self.tasks.is_empty() {
                    empty_state(ui, "You're all caught up", "Add a task above to get started.");
                } else {
                    let visible: Vec<db::Task> = self.tasks.iter().take(6).cloned().collect();
                    for task in visible {
                        let id = task.id;
                        task_row(ui, &task, |done| self.set_task_done(id, done));
                        tasks_meta(ui, &task);
                    }
                }
            });

            panel(&mut columns[1], "Today in Dayflow", |ui| {
                let calendar_draft = &self.calendar;
                let calendar_label = format!(
                    "{}-{}-{:02}",
                    calendar_draft.year, calendar_draft.month, 1
                );
                feature_line(
                    ui,
                    "\u{25A6}",
                    "Calendar",
                    &format!("Showing {calendar_label}"),
                );
                let boards_label = if self.boards.boards.is_empty() {
                    "Create a board to get started".to_string()
                } else {
                    format!("{} board{}", self.boards.boards.len(),
                        if self.boards.boards.len() == 1 { "" } else { "s" })
                };
                feature_line(ui, "\u{25A4}", "Boards", &boards_label);
                feature_line(
                    ui,
                    "\u{25A7}",
                    "Notes",
                    &format!("{} note{}", self.notes.notes.len(),
                        if self.notes.notes.len() == 1 { "" } else { "s" }),
                );
                feature_line(
                    ui,
                    "$",
                    "Money",
                    &format!("{} transaction{}", self.money.transactions.len(),
                        if self.money.transactions.len() == 1 { "" } else { "s" }),
                );
                feature_line(
                    ui,
                    "\u{21BB}",
                    "Routines",
                    &format!("{} habit{}", self.routines.rows.len(),
                        if self.routines.rows.len() == 1 { "" } else { "s" }),
                );
            });
        });
    }

    // ---------------------------------------------------------- Calendar page
    fn calendar_page(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Calendar").size(29.0).strong().color(WHITE));
        ui.add_space(5.0);
        ui.label(
            RichText::new("Plan your days, weeks, and months. Tasks with a due date show up here.")
                .size(14.0)
                .color(MUTED),
        );
        ui.add_space(18.0);

        if let Err(error) = self.calendar.ensure_loaded(self.store.as_store()) {
            ui.label(RichText::new(error).color(RED));
            return;
        }

        panel(ui, "Month", |ui| {
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new("<").fill(PANEL_ALT).stroke(Stroke::NONE)
                    .corner_radius(egui::CornerRadius::same(6))).clicked() {
                    advance_month(&mut self.calendar.year, &mut self.calendar.month, -1);
                }
                let label = format!("{} - {:02}", self.calendar.year, self.calendar.month);
                ui.label(RichText::new(label).size(18.0).strong().color(WHITE));
                if ui.add(egui::Button::new(">").fill(PANEL_ALT).stroke(Stroke::NONE)
                    .corner_radius(egui::CornerRadius::same(6))).clicked() {
                    advance_month(&mut self.calendar.year, &mut self.calendar.month, 1);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let today = Local::now().date_naive();
                    if ui.add(egui::Button::new("Today").fill(PANEL_ALT).stroke(Stroke::NONE)
                        .corner_radius(egui::CornerRadius::same(6))).clicked() {
                        self.calendar.year = today.year();
                        self.calendar.month = today.month();
                        self.calendar.draft_date = today.format("%Y-%m-%d").to_string();
                    }
                });
            });
        });
        ui.add_space(12.0);

        let month_label = month_name(self.calendar.year, self.calendar.month);
        panel(ui, &format!("{month_label} {}", self.calendar.year), |ui| {
            render_month_grid(ui, self.calendar.year, self.calendar.month,
                              &self.calendar.cached_tasks);
        });

        ui.add_space(18.0);
        panel(ui, "Add a task on this day", |ui| {
            ui.horizontal(|ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.calendar.draft_title)
                        .hint_text("Task title")
                        .desired_width(f32::INFINITY),
                );
                let add = ui.add_sized([88.0, 30.0], primary_button("Add"));
                if add.clicked()
                    || (response.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    self.add_calendar_task();
                }
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Date (YYYY-MM-DD)").size(11.0).color(MUTED));
                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.calendar.draft_date)
                        .hint_text("2026-12-01")
                        .desired_width(160.0)
                        .background_color(FIELD_BG),
                );
                ui.add_space(12.0);
                ui.label(RichText::new("Time (HH:MM, optional)").size(11.0).color(MUTED));
                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.calendar.draft_time)
                        .hint_text("09:00")
                        .desired_width(110.0)
                        .background_color(FIELD_BG),
                );
                ui.add_space(12.0);
                let mut enabled = self.calendar.draft_schedule_enabled;
                if ui.checkbox(&mut enabled, "Remind me").changed() {
                    self.calendar.draft_schedule_enabled = enabled;
                }
            });
            if let Some(error) = &self.notification_status {
                ui.add_space(6.0);
                ui.label(RichText::new(error).size(11.0).color(RED));
            }
        });
    }

    fn add_calendar_task(&mut self) {
        let title = self.calendar.draft_title.trim().to_owned();
        if title.is_empty() {
            return;
        }
        let (due_at, reminder_at) = schedule_strings(
            true, // calendar entry always carries a due date
            &self.calendar.draft_date,
            &self.calendar.draft_time,
            self.notification_prefs.lead_minutes,
        );
        match self
            .store
            .as_store()
            .add_task(&title, due_at.as_deref(), reminder_at.as_deref())
        {
            Ok(_) => {
                self.calendar.draft_title.clear();
                self.calendar.last_loaded = (-1, 0);
                self.reload_tasks();
                self.request_sync_flush();
                self.notification_status = Some("Task added to the calendar.".to_string());
            }
            Err(error) => self.notification_status = Some(format!("Could not save task: {error}")),
        }
    }

    // ------------------------------------------------------------ Tasks page
    fn tasks_page(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Tasks").size(29.0).strong().color(WHITE));
        ui.add_space(5.0);
        ui.label(
            RichText::new("Everything you've added to your workspace. Tick when done.")
                .size(14.0)
                .color(MUTED),
        );
        ui.add_space(18.0);

        panel(ui, "Add a task", |ui| {
            ui.horizontal(|ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.overview_draft.title)
                        .hint_text("What needs to get done?")
                        .desired_width(f32::INFINITY),
                );
                let add = ui.add_sized([88.0, 30.0], primary_button("Add task"));
                if add.clicked()
                    || (response.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    self.add_task_from_form();
                }
            });
            ui.add_space(8.0);
            schedule_form(
                ui,
                &mut self.overview_draft.schedule_enabled,
                &mut self.overview_draft.date,
                &mut self.overview_draft.time,
            );
        });

        ui.add_space(18.0);
        if self.tasks.is_empty() {
            panel(ui, "No tasks yet", |ui| {
                empty_state(
                    ui,
                    "Tasks you add will appear here.",
                    "They will sync to the cloud as soon as you're signed in.",
                );
            });
        } else {
            let snapshot: Vec<db::Task> = self.tasks.clone();
            panel(ui, "All tasks", |ui| {
                for task in snapshot {
                    let id = task.id;
                    let due = task.due_at.clone();
                    let reminder = task.reminder_at.clone();
                    let notified = task.notified;
                    let title = task.title.clone();
                    task_row(ui, &task, |done| self.set_task_done(id, done));
                    tasks_meta(ui, &task);
                    ui.horizontal(|ui| {
                        if let Some(label) = due_label(&due) {
                            ui.label(RichText::new(label).size(10.0).color(MUTED));
                            ui.add_space(8.0);
                        }
                        if let Some(label) = reminder_label(&reminder, notified) {
                            ui.label(RichText::new(label).size(10.0).color(if notified { MUTED } else { BLUE }));
                            ui.add_space(8.0);
                        }
                        if ui.add(small_button("Reschedule")).clicked() {
                            self.open_reschedule(id, &title, due.as_deref());
                        }
                        if ui.add(small_button("Remove")).clicked() {
                            self.delete_task(id);
                        }
                    });
                    ui.add_space(8.0);
                }
            });
        }
    }

    fn open_reschedule(&mut self, id: i64, title: &str, current_due: Option<&str>) {
        self.overview_draft.title = title.to_string();
        self.overview_draft.date = current_due
            .and_then(|iso| chrono::DateTime::parse_from_rfc3339(iso).ok())
            .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| Local::now().date_naive().format("%Y-%m-%d").to_string());
        self.overview_draft.time = current_due
            .and_then(|iso| chrono::DateTime::parse_from_rfc3339(iso).ok())
            .map(|dt| dt.with_timezone(&Local).format("%H:%M").to_string())
            .unwrap_or_else(|| "09:00".to_string());
        self.overview_draft.schedule_enabled = current_due.is_some();
        self.notification_status = Some(format!("Editing '{title}'. Set a date and time, then click Add task to apply."));
        let _ = id;
        self.page = Page::Tasks;
    }

    fn delete_task(&mut self, id: i64) {
        match self.store.as_store().delete_task(id) {
            Ok(_) => {
                self.reload_tasks();
                self.request_sync_flush();
            }
            Err(error) => self.notification_status = Some(format!("Could not delete task: {error}")),
        }
    }

    // ----------------------------------------------------------- Boards page
    fn boards_page(&mut self, ui: &mut egui::Ui) {
        if let Err(error) = self.boards.reload_boards(self.store.as_store()) {
            ui.label(RichText::new(error).color(RED));
            return;
        }

        ui.label(RichText::new("Boards").size(29.0).strong().color(WHITE));
        ui.add_space(5.0);
        ui.label(
            RichText::new("Plan visually. Move cards across columns as work progresses.")
                .size(14.0)
                .color(MUTED),
        );
        ui.add_space(18.0);

        ui.columns(2, |columns| {
            panel(&mut columns[0], "Boards", |ui| {
                if self.boards.boards.is_empty() {
                    empty_state(ui, "No boards yet", "Create one to start planning.");
                }
                for board in self.boards.boards.clone() {
                    let active = self.boards.active_board == Some(board.id);
                    let fill = if active { Color32::from_rgb(34, 61, 112) } else { PANEL_ALT };
                    let label = if board.archived {
                        format!("{} (archived)", board.name)
                    } else {
                        board.name.clone()
                    };
                    let button = egui::Button::new(
                        RichText::new(label).color(WHITE).size(14.0),
                    )
                    .fill(fill)
                    .stroke(Stroke::NONE)
                    .corner_radius(egui::CornerRadius::same(8))
                    .min_size(Vec2::new(220.0, 36.0));
                    if ui.add(button).clicked() {
                        let _ = self.boards.open_board(self.store.as_store(), board.id);
                    }

                    // Per-board actions: rename / archive.
                    let mut rename = self.boards.renaming_board == Some(board.id);
                    ui.horizontal(|ui| {
                        if ui.add(small_button("Rename")).clicked() {
                            self.boards.renaming_board = Some(board.id);
                            self.boards.rename_board_text = board.name.clone();
                        }
                        if ui.add(small_button("Archive")).clicked() {
                            if let Err(error) = self.store.as_store().archive_board(board.id) {
                                self.notification_status =
                                    Some(format!("Could not archive board: {error}"));
                            } else {
                                let _ = self.boards.reload_boards(self.store.as_store());
                            }
                        }
                    });
                    if rename {
                        rename = false;
                        let board_id = board.id;
                        ui.horizontal(|ui| {
                            let response = ui.add(
                                egui::TextEdit::singleline(&mut self.boards.rename_board_text)
                                    .desired_width(150.0)
                                    .background_color(FIELD_BG),
                            );
                            let save = ui.add(small_button("Save"));
                            let cancel = ui.add(small_button("Cancel"));
                            if save.clicked()
                                || (response.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                            {
                                let name = self.boards.rename_board_text.trim().to_string();
                                if !name.is_empty() {
                                    if let Err(error) =
                                        self.store.as_store().rename_board(board_id, &name)
                                    {
                                        self.notification_status =
                                            Some(format!("Could not rename board: {error}"));
                                    } else {
                                        let _ = self.boards.reload_boards(self.store.as_store());
                                    }
                                }
                                self.boards.renaming_board = None;
                            }
                            if cancel.clicked() {
                                self.boards.renaming_board = None;
                            }
                        });
                        let _ = rename;
                    }
                    ui.add_space(4.0);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut self.boards.new_board_name)
                            .hint_text("New board name")
                            .desired_width(f32::INFINITY)
                            .background_color(FIELD_BG),
                    );
                    if ui.add(primary_button("Create board")).clicked()
                        || (response.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        self.create_board();
                    }
                });
            });

            panel(&mut columns[1], "Active board", |ui| {
                if self.boards.pending_board_count > 0 {
                    ui.label(
                        RichText::new(format!(
                            "{} board{} waiting to sync",
                            self.boards.pending_board_count,
                            if self.boards.pending_board_count == 1 { "" } else { "s" }
                        ))
                        .size(10.5)
                        .color(MUTED),
                    );
                    ui.add_space(6.0);
                }
                match self.boards.active_board {
                    Some(id) => self.render_board(ui, id),
                    None => {
                        empty_state(ui, "Select a board", "Pick a board on the left to load its columns.");
                    }
                }
            });
        });
    }

    fn create_board(&mut self) {
        let name = self.boards.new_board_name.trim().to_owned();
        if name.is_empty() {
            return;
        }
        match self.store.as_store().create_board(&name) {
            Ok(board) => {
                self.boards.new_board_name.clear();
                let _ = self.boards.reload_boards(self.store.as_store());
                let _ = self.boards.open_board(self.store.as_store(), board.id);
            }
            Err(error) => self.notification_status = Some(format!("Could not create board: {error}")),
        }
    }

    fn render_board(&mut self, ui: &mut egui::Ui, board_id: i64) {
        let columns: Vec<db::BoardColumn> = self
            .boards
            .columns
            .iter()
            .filter(|column| column.board_id == board_id)
            .cloned()
            .collect();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(
                    format!(
                        "{} column{}",
                        columns.len(),
                        if columns.len() == 1 { "" } else { "s" }
                    ),
                )
                .size(11.0)
                .color(MUTED),
            );
        });
        ui.add_space(8.0);

        let board_columns: Vec<db::BoardColumn> = columns.clone();
        let mut new_card_by_column: std::collections::HashMap<i64, String> =
            std::collections::HashMap::new();
        for column in &board_columns {
            let cards = self
                .boards
                .cards_by_column
                .get(&column.id)
                .cloned()
                .unwrap_or_default();
            let column_id = column.id;
            let column_name = column.name.clone();
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&column_name).strong().size(14.0).color(WHITE));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(small_button("Delete")).clicked() {
                            self.delete_column(column_id);
                        }
                        if ui.add(small_button("Rename")).clicked() {
                            self.boards.renaming_column = Some(column_id);
                            self.boards.rename_column_text = column_name.clone();
                        }
                    });
                });

                if self.boards.renaming_column == Some(column_id) {
                    ui.horizontal(|ui| {
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut self.boards.rename_column_text)
                                .desired_width(150.0)
                                .background_color(FIELD_BG),
                        );
                        let save = ui.add(small_button("Save"));
                        let cancel = ui.add(small_button("Cancel"));
                        if save.clicked()
                            || (response.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                        {
                            let name = self.boards.rename_column_text.trim().to_string();
                            if !name.is_empty() {
                                if let Err(error) =
                                    self.store.as_store().rename_column(column_id, &name)
                                {
                                    self.notification_status =
                                        Some(format!("Could not rename column: {error}"));
                                } else {
                                    let _ = self.boards.open_board(self.store.as_store(), board_id);
                                }
                            }
                            self.boards.renaming_column = None;
                        }
                        if cancel.clicked() {
                            self.boards.renaming_column = None;
                        }
                    });
                }

                ui.add_space(4.0);
                if cards.is_empty() {
                    ui.label(
                        RichText::new("No cards yet. Add one below.")
                            .size(11.0)
                            .color(MUTED),
                    );
                    ui.add_space(4.0);
                }
                for card in cards.iter() {
                    // A card whose stored board no longer matches the board on
                    // screen predates a move; skip it rather than render it in
                    // the wrong place.
                    if card.board_id != board_id {
                        continue;
                    }
                    let card_id = card.id;
                    if self.boards.editing_card == Some(card_id) {
                        // Inline editor.
                        egui::Frame::new()
                            .fill(PANEL_ALT)
                            .stroke(Stroke::new(STROKE_W, Color32::from_rgb(36, 51, 75)))
                            .corner_radius(egui::CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.boards.editing_title)
                                        .hint_text("Card title")
                                        .desired_width(f32::INFINITY)
                                        .background_color(FIELD_BG),
                                );
                                ui.add_space(4.0);
                                ui.add(
                                    egui::TextEdit::multiline(&mut self.boards.editing_body)
                                        .hint_text("Details (optional)")
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(4usize)
                                        .background_color(FIELD_BG),
                                );
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    if ui.add(primary_button("Save card")).clicked() {
                                        self.save_edited_card(card_id);
                                    }
                                    if ui.add(small_button("Cancel")).clicked() {
                                        self.boards.editing_card = None;
                                    }
                                    if ui.add(small_button("Delete")).clicked() {
                                        self.delete_card(card_id);
                                    }
                                });
                            });
                    } else {
                        card_tile(ui, card, |direction| {
                            self.move_card_by(card_id, column_id, cards.len(), direction);
                        });
                        // Hover row of per-card actions.
                        ui.horizontal(|ui| {
                            if ui.add(small_button("Edit")).clicked() {
                                self.boards.begin_edit_card(card);
                            }
                            if ui.add(small_button("Delete")).clicked() {
                                self.delete_card(card_id);
                            }
                        });
                    }
                }
                let mut new_title = String::new();
                ui.horizontal(|ui| {
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut new_title)
                            .hint_text("New card")
                            .desired_width(160.0)
                            .background_color(FIELD_BG),
                    );
                    if ui.add(primary_button("Add")).clicked()
                        || (response.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        new_card_by_column.insert(column.id, new_title.trim().to_string());
                    }
                });
                ui.add_space(10.0);
            });
            ui.add_space(10.0);
        }

        // Apply queued creations from the per-column quick-add bars.
        for (column_id, title) in new_card_by_column {
            if title.is_empty() {
                continue;
            }
            let position = self
                .boards
                .cards_by_column
                .get(&column_id)
                .map(|cards| cards.len() as i64)
                .unwrap_or(0);
            match self.store.as_store().create_card(column_id, board_id, &title, "", position) {
                Ok(card) => {
                    self.boards
                        .cards_by_column
                        .entry(column_id)
                        .or_default()
                        .push(card);
                }
                Err(error) => {
                    self.notification_status = Some(format!("Could not add card: {error}"));
                }
            }
        }

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.boards.new_column_name)
                    .hint_text("Add a column")
                    .desired_width(f32::INFINITY)
                    .background_color(FIELD_BG),
            );
            if ui.add(primary_button("Add column")).clicked()
                || (response.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                self.create_column(board_id);
            }
        });
    }

    fn create_column(&mut self, board_id: i64) {
        let name = self.boards.new_column_name.trim().to_owned();
        if name.is_empty() {
            return;
        }
        let position = self.boards.columns.len() as i64;
        match self.store.as_store().create_column(board_id, &name, position) {
            Ok(_) => {
                self.boards.new_column_name.clear();
                let _ = self.boards.open_board(self.store.as_store(), board_id);
            }
            Err(error) => self.notification_status = Some(format!("Could not add column: {error}")),
        }
    }

    fn delete_column(&mut self, column_id: i64) {
        let board_id = self.boards.active_board.unwrap_or(0);
        match self.store.as_store().delete_column(column_id) {
            Ok(_) => {
                let _ = self.boards.open_board(self.store.as_store(), board_id);
            }
            Err(error) => self.notification_status = Some(format!("Could not delete column: {error}")),
        }
    }

    fn delete_card(&mut self, card_id: i64) {
        let board_id = self.boards.active_board.unwrap_or(0);
        match self.store.as_store().delete_card(card_id) {
            Ok(_) => {
                self.boards.editing_card = None;
                let _ = self.boards.open_board(self.store.as_store(), board_id);
            }
            Err(error) => self.notification_status = Some(format!("Could not delete card: {error}")),
        }
    }

    fn save_edited_card(&mut self, card_id: i64) {
        let title = self.boards.editing_title.trim().to_string();
        let body = self.boards.editing_body.clone();
        let board_id = self.boards.active_board.unwrap_or(0);
        if title.is_empty() {
            self.notification_status = Some("A card needs a title.".to_string());
            return;
        }
        match self.store.as_store().update_card(card_id, &title, &body) {
            Ok(_) => {
                self.boards.editing_card = None;
                let _ = self.boards.open_board(self.store.as_store(), board_id);
            }
            Err(error) => self.notification_status = Some(format!("Could not update card: {error}")),
        }
    }

    fn move_card_by(&mut self, card_id: i64, current_column_id: i64, column_size: usize, direction: i8) {
        let column_index = self
            .boards
            .columns
            .iter()
            .position(|col| col.id == current_column_id);
        let new_column_index = match (column_index, direction) {
            (Some(idx), -1) if idx > 0 => Some(idx - 1),
            (Some(idx), 1) if idx + 1 < self.boards.columns.len() => Some(idx + 1),
            _ => None,
        };
        match new_column_index {
            Some(new_idx) => {
                let new_column_id = self.boards.columns[new_idx].id;
                let new_position = if direction == -1 {
                    // Place at the end of the destination column for predictability.
                    self.boards
                        .cards_by_column
                        .get(&new_column_id)
                        .map(|cards| cards.len() as i64)
                        .unwrap_or(0)
                } else {
                    // Coming from the left, also append.
                    self.boards
                        .cards_by_column
                        .get(&new_column_id)
                        .map(|cards| cards.len() as i64)
                        .unwrap_or(0)
                };
                if let Err(error) = self.store.as_store().move_card(card_id, new_column_id, new_position) {
                    self.notification_status = Some(format!("Could not move card: {error}"));
                    return;
                }
                // Reopen the board to refresh positions.
                let board_id = self.boards.active_board.unwrap_or(0);
                let _ = self.boards.open_board(self.store.as_store(), board_id);
            }
            None => {
                let _ = column_size;
                self.notification_status = Some("Already at the edge of the board.".to_string());
            }
        }
    }

    // ------------------------------------------------------------ Notes page
    fn notes_page(&mut self, ui: &mut egui::Ui) {
        if let Err(error) = self.notes.reload(self.store.as_store()) {
            ui.label(RichText::new(error).color(RED));
            return;
        }
        ui.label(RichText::new("Notes").size(29.0).strong().color(WHITE));
        ui.add_space(5.0);
        ui.label(
            RichText::new("Markdown-style notes in a folder tree. Stored locally, exported as text.")
                .size(14.0)
                .color(MUTED),
        );
        ui.add_space(18.0);

        ui.columns(2, |columns| {
            panel(&mut columns[0], "Files", |ui| {
                let mut folder_root: Vec<db::NoteRow> = Vec::new();
                for note in &self.notes.notes {
                    if note.parent_id.is_none() {
                        folder_root.push(note.clone());
                    }
                }
                if folder_root.is_empty() {
                    empty_state(ui, "Nothing here yet", "Create a note or a folder.");
                }
                for root in folder_root {
                    render_note_tree(ui, &root, &self.notes.notes.clone(), &mut self.notes.selected);
                }
                ui.add_space(8.0);
                // Where new items will land.
                let destination = self.notes.current_folder;
                let destination_label = destination
                    .and_then(|id| self.notes.notes.iter().find(|n| n.id == id))
                    .map(|n| n.name.clone())
                    .unwrap_or_else(|| "the root".to_string());
                ui.label(
                    RichText::new(format!("New items go in {destination_label}"))
                        .size(11.0)
                        .color(MUTED),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button("New note")).clicked() {
                        self.create_in_current_folder(db::NoteKind::Note, "Untitled note");
                    }
                    if ui.add(egui::Button::new("New folder")
                        .fill(PANEL_ALT).stroke(Stroke::NONE)
                        .corner_radius(egui::CornerRadius::same(7))).clicked()
                    {
                        self.create_in_current_folder(db::NoteKind::Folder, "New folder");
                    }
                    if ui.add(small_button("Root")).clicked() {
                        self.notes.current_folder = None;
                        let _ = self.notes.reload(self.store.as_store());
                    }
                });

                // Contents of the folder that new items land in.
                if destination.is_some() {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("Inside this folder").size(11.0).strong().color(MUTED),
                    );
                    ui.add_space(4.0);
                    let children = self.notes.folder_children.clone();
                    if children.is_empty() {
                        ui.label(
                            RichText::new("This folder is empty.")
                                .size(11.5)
                                .color(MUTED),
                        );
                    }
                    for child in children {
                        let child_id = child.id;
                        let child_name = if child.name.is_empty() {
                            "(untitled)".to_string()
                        } else {
                            child.name.clone()
                        };
                        let is_folder = child.kind == db::NoteKind::Folder;
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} {}",
                                    if is_folder { "\u{1F4C1}" } else { "\u{1F4C4}" },
                                    child_name
                                ))
                                .size(12.5)
                                .color(WHITE),
                            );
                            if ui.add(small_button("Open")).clicked() {
                                self.notes.selected = Some(child_id);
                                self.notes.draft_body = child.body.clone();
                            }
                            if is_folder && ui.add(small_button("Enter")).clicked() {
                                self.notes.current_folder = Some(child_id);
                                let _ = self.notes.reload(self.store.as_store());
                            }
                        });
                    }
                }
            });

            panel(&mut columns[1], "Editor", |ui| {
                if let Some(id) = self.notes.selected {
                    if let Ok(Some(note)) = self.store.as_store().get_note(id) {
                        let is_folder = note.kind == db::NoteKind::Folder;
                        if self.notes.renaming == Some(id) {
                            ui.horizontal(|ui| {
                                let response = ui.add(
                                    egui::TextEdit::singleline(&mut self.notes.rename_text)
                                        .desired_width(240.0)
                                        .background_color(FIELD_BG),
                                );
                                let save = ui.add(small_button("Save"));
                                let cancel = ui.add(small_button("Cancel"));
                                if save.clicked()
                                    || (response.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                                {
                                    let name = self.notes.rename_text.trim().to_string();
                                    if !name.is_empty() {
                                        if let Err(error) =
                                            self.store.as_store().rename_note(id, &name)
                                        {
                                            self.notification_status =
                                                Some(format!("Could not rename note: {error}"));
                                        } else {
                                            let _ = self.notes.reload(self.store.as_store());
                                        }
                                    }
                                    self.notes.renaming = None;
                                }
                                if cancel.clicked() {
                                    self.notes.renaming = None;
                                }
                            });
                            ui.add_space(8.0);
                        } else {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(if note.name.is_empty() { "(untitled)" } else { &note.name })
                                        .size(18.0)
                                        .strong()
                                        .color(WHITE),
                                );
                                if ui.add(small_button("Rename")).clicked() {
                                    self.notes.renaming = Some(id);
                                    self.notes.rename_text = note.name.clone();
                                }
                                if is_folder && ui.add(small_button("Add inside")).clicked() {
                                    self.notes.current_folder = Some(id);
                                }
                            });
                            ui.add_space(6.0);
                        }

                        if is_folder {
                            ui.label(
                                RichText::new(
                                    "This is a folder. Select 'Add inside' then create a note to nest it here.",
                                )
                                .size(11.5)
                                .color(MUTED),
                            );
                            ui.add_space(8.0);
                            let response = ui.add(
                                egui::TextEdit::multiline(&mut self.notes.draft_body)
                                    .hint_text("Folder notes (optional)")
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(6usize)
                                    .background_color(FIELD_BG),
                            );
                            if response.changed() {
                                if let Err(error) =
                                    self.store.as_store().save_note_body(id, &self.notes.draft_body)
                                {
                                    self.notification_status =
                                        Some(format!("Could not save note: {error}"));
                                }
                            }
                        } else {
                            let response = ui.add(
                                egui::TextEdit::multiline(&mut self.notes.draft_body)
                                    .hint_text("Write thoughts here...")
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(18usize)
                                    .background_color(FIELD_BG),
                            );
                            if response.changed() {
                                if let Err(error) =
                                    self.store.as_store().save_note_body(id, &self.notes.draft_body)
                                {
                                    self.notification_status =
                                        Some(format!("Could not save note: {error}"));
                                }
                            }
                            ui.add_space(8.0);
                            render_markdown_preview(ui, &self.notes.draft_body);
                        }

                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(format!(
                                "created {} · last edited {}",
                                db::format_local_day(&note.created_at),
                                db::format_local_day(&note.updated_at)
                            ))
                            .size(10.0)
                            .color(MUTED),
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.add(small_button("Copy as text")).clicked() {
                                // Title, blank line, body: the plain-text export.
                                let mut export = String::new();
                                if !note.name.is_empty() {
                                    export.push_str(&note.name);
                                    export.push_str("\n\n");
                                }
                                export.push_str(&self.notes.draft_body);
                                ui.ctx().copy_text(export);
                                self.notification_status =
                                    Some("Note copied to the clipboard as text.".to_string());
                            }
                            if ui.add(egui::Button::new("Delete note")
                                .fill(Color32::from_rgb(120, 53, 70))
                                .stroke(Stroke::NONE)
                                .corner_radius(egui::CornerRadius::same(7))).clicked()
                            {
                                self.delete_note(id);
                            }
                        });
                    }
                } else {
                    empty_state(ui, "No note selected", "Pick a note on the left, or create a new one.");
                }
            });
        });
    }

    fn create_selected(&mut self, kind: db::NoteKind, parent_id: Option<i64>, suggested: &str) {
        match self.store.as_store().create_note(kind, parent_id, suggested, "") {
            Ok(note) => {
                self.notes.selected = Some(note.id);
                self.notes.draft_body.clear();
                let _ = self.notes.reload(self.store.as_store());
            }
            Err(error) => self.notification_status = Some(format!("Could not create note: {error}")),
        }
    }

    /// Creates a note inside the folder the user is currently browsing.
    fn create_in_current_folder(&mut self, kind: db::NoteKind, suggested: &str) {
        let parent = self.notes.current_folder;
        self.create_selected(kind, parent, suggested);
    }

    fn delete_note(&mut self, id: i64) {
        match self.store.as_store().delete_note(id) {
            Ok(_) => {
                self.notes.selected = None;
                self.notes.draft_body.clear();
                let _ = self.notes.reload(self.store.as_store());
            }
            Err(error) => self.notification_status = Some(format!("Could not delete note: {error}")),
        }
    }

    // ------------------------------------------------------------ Money page
    fn money_page(&mut self, ui: &mut egui::Ui) {
        if let Err(error) = self.money.reload(self.store.as_store()) {
            ui.label(RichText::new(error).color(RED));
            return;
        }
        ui.label(RichText::new("Money").size(29.0).strong().color(WHITE));
        ui.add_space(5.0);
        ui.label(
            RichText::new("Track income and expenses locally with optional categories.")
                .size(14.0)
                .color(MUTED),
        );
        ui.add_space(18.0);

        let today = Local::now().date_naive();
        let (income, expense) = self
            .store
            .as_store()
            .month_summary(today.year(), today.month())
            .unwrap_or((0.0, 0.0));

        panel(ui, "This month", |ui| {
            ui.horizontal(|ui| {
                stat_inline(ui, "Income", format!("{:.2}", income), GREEN);
                ui.add_space(40.0);
                stat_inline(ui, "Expenses", format!("{:.2}", expense), RED);
                ui.add_space(40.0);
                stat_inline(ui, "Net", format!("{:.2}", income - expense), BLUE);
            });
        });

        ui.add_space(18.0);
        panel(ui, "Add a transaction", |ui| {
            ui.horizontal(|ui| {
                let income_button = ui.add(
                    primary_tab_button("Income", self.money.kind == MoneyKind::Income),
                );
                let expense_button = ui.add(
                    primary_tab_button("Expense", self.money.kind == MoneyKind::Expense),
                );
                if income_button.clicked() {
                    self.money.kind = MoneyKind::Income;
                }
                if expense_button.clicked() {
                    self.money.kind = MoneyKind::Expense;
                }
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Amount").size(11.0).color(MUTED));
                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.money.amount_input)
                        .hint_text("0.00")
                        .desired_width(140.0)
                        .background_color(FIELD_BG),
                );
                ui.add_space(12.0);
                ui.label(RichText::new("Category").size(11.0).color(MUTED));
                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.money.category)
                        .hint_text("Food, Salary…")
                        .desired_width(160.0)
                        .background_color(FIELD_BG),
                );
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Date").size(11.0).color(MUTED));
                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.money.occurred_date)
                        .hint_text("2026-12-09")
                        .desired_width(150.0)
                        .background_color(FIELD_BG),
                );
                ui.add_space(12.0);
                ui.label(RichText::new("Note").size(11.0).color(MUTED));
                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.money.note)
                        .hint_text("Optional")
                        .desired_width(f32::INFINITY)
                        .background_color(FIELD_BG),
                );
            });
            ui.add_space(8.0);
            if ui.add(primary_button("Save transaction")).clicked() {
                self.save_transaction();
            }
        });

        ui.add_space(18.0);
        let snapshot: Vec<db::Transaction> = self.money.transactions.clone();
        panel(ui, "Recent activity", |ui| {
            if snapshot.is_empty() {
                empty_state(ui, "Nothing to show", "Add your income and expenses above.");
                return;
            }
            for tx in snapshot {
                let id = tx.id;
                ui.horizontal(|ui| {
                    let label = if tx.kind == db::TransactionKind::Income {
                        format!("+{:.2}", tx.amount)
                    } else {
                        format!("-{:.2}", tx.amount)
                    };
                    let color = if tx.kind == db::TransactionKind::Income { GREEN } else { RED };
                    ui.label(RichText::new(label).strong().size(14.0).color(color));
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new(
                            if tx.category.is_empty() {
                                format!("{:?} on {}", tx.kind, db::format_local_day(&tx.occurred_at))
                            } else {
                                format!("{:?} · {} · {}", tx.kind, tx.category, db::format_local_day(&tx.occurred_at))
                            },
                        )
                        .size(12.0)
                        .color(WHITE),
                    );
                    if !tx.note.is_empty() {
                        ui.label(RichText::new(format!("— {}", tx.note)).size(11.0).color(MUTED));
                    }
                    ui.label(
                        RichText::new(format!("· saved {}", db::format_local_day(&tx.updated_at)))
                            .size(10.0)
                            .color(MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(small_button("Remove")).clicked() {
                            if let Err(error) = self.store.as_store().delete_transaction(id) {
                                self.notification_status = Some(format!("Could not delete: {error}"));
                            } else {
                                let _ = self.money.reload(self.store.as_store());
                            }
                        }
                    });
                });
                ui.add_space(4.0);
            }
        });
    }

    fn save_transaction(&mut self) {
        let amount: f64 = match self.money.amount_input.trim().parse::<f64>() {
            Ok(value) if value.is_finite() => value,
            _ => {
                self.notification_status = Some("Enter a valid amount.".to_string());
                return;
            }
        };
        let date = match parse_local_date(&self.money.occurred_date) {
            Ok(date) => Local
                .from_local_datetime(&date.and_hms_opt(12, 0, 0).unwrap())
                .single()
                .map(|dt| dt.with_timezone(&Utc).to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
                .unwrap_or_default(),
            Err(error) => {
                self.notification_status = Some(error);
                return;
            }
        };
        let kind = match self.money.kind {
            MoneyKind::Income => db::TransactionKind::Income,
            MoneyKind::Expense => db::TransactionKind::Expense,
        };
        match self.store.as_store().create_transaction(
            kind,
            amount,
            &self.money.category,
            &self.money.note,
            &date,
        ) {
            Ok(_) => {
                self.money.amount_input.clear();
                self.money.note.clear();
                let _ = self.money.reload(self.store.as_store());
            }
            Err(error) => self.notification_status = Some(format!("Could not save: {error}")),
        }
    }

    // -------------------------------------------------------- Routines page
    fn routines_page(&mut self, ui: &mut egui::Ui) {
        if let Err(error) = self.routines.reload(self.store.as_store()) {
            ui.label(RichText::new(error).color(RED));
            return;
        }
        ui.label(RichText::new("Routines").size(29.0).strong().color(WHITE));
        ui.add_space(5.0);
        ui.label(
            RichText::new("Daily habits and the streaks you keep.")
                .size(14.0)
                .color(MUTED),
        );
        ui.add_space(18.0);

        panel(ui, "Add a routine", |ui| {
            ui.horizontal(|ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.routines.new_name)
                        .hint_text("Run for 20 minutes")
                        .desired_width(f32::INFINITY)
                        .background_color(FIELD_BG),
                );
                if ui.add(primary_button("Add routine")).clicked()
                    || (response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    self.create_routine();
                }
            });
        });

        ui.add_space(18.0);
        let snapshot: Vec<db::RoutineRow> = self.routines.rows.clone();
        panel(ui, "Today", |ui| {
            if snapshot.is_empty() {
                empty_state(ui, "No routines yet", "Add one above to start tracking.");
                return;
            }
            for row in snapshot {
                let id = row.routine.id;
                let name = row.routine.name.clone();
                let streak = row.streak_days;
                let done = row.done_today;
                let started = row.routine.created_at.clone();
                let last_update = row.routine.updated_at.clone();
                ui.horizontal(|ui| {
                    let mut toggled = done;
                    if ui.checkbox(&mut toggled, "").changed() {
                        if let Err(error) = self.store.as_store().toggle_routine_today(id, toggled) {
                            self.notification_status = Some(format!("Could not update: {error}"));
                        }
                        let _ = self.routines.reload(self.store.as_store());
                    }
                    ui.label(
                        if toggled {
                            RichText::new(name).strong().size(14.0).strikethrough().color(MUTED)
                        } else {
                            RichText::new(name).strong().size(14.0).color(WHITE)
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let streak_label = if streak == 1 {
                            "1 day streak".to_string()
                        } else {
                            format!("{streak} day streak")
                        };
                        ui.label(RichText::new(streak_label).size(11.0).color(GREEN));
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(format!(
                                "started {} · updated {}",
                                db::format_local_day(&started),
                                db::format_local_day(&last_update)
                            ))
                            .size(10.0)
                            .color(MUTED),
                        );
                        ui.add_space(12.0);
                        if ui.add(small_button("Remove")).clicked() {
                            if let Err(error) = self.store.as_store().delete_routine(id) {
                                self.notification_status = Some(format!("Could not delete: {error}"));
                            } else {
                                let _ = self.routines.reload(self.store.as_store());
                            }
                        }
                    });
                });
                ui.add_space(4.0);
            }
        });
    }

    fn create_routine(&mut self) {
        let name = self.routines.new_name.trim().to_owned();
        if name.is_empty() {
            return;
        }
        match self.store.as_store().create_routine(&name) {
            Ok(_) => {
                self.routines.new_name.clear();
                let _ = self.routines.reload(self.store.as_store());
            }
            Err(error) => self.notification_status = Some(format!("Could not create routine: {error}")),
        }
    }

    // --------------------------------------------------------- Account page
    fn account_page(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Account").size(29.0).strong().color(WHITE));
        ui.add_space(5.0);
        ui.label(
            RichText::new("Sign in to sync tasks, and pick what Dayflow will tell you about.")
                .size(14.0)
                .color(MUTED),
        );
        ui.add_space(18.0);

        ui.columns(2, |columns| {
            match &self.account.session {
                Some(session) => {
                    let email = session.email.clone();
                    let uid = session.uid.clone();
                    panel(&mut columns[0], "Signed in", |ui| {
                        ui.label(RichText::new(email).size(15.0).strong().color(WHITE));
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!("Firebase UID: {uid}"))
                                .size(11.0)
                                .color(MUTED),
                        );
                        ui.add_space(12.0);
                        if let Some(status) = &self.account.last_status {
                            ui.label(RichText::new(status).size(12.0).color(GREEN));
                            ui.add_space(8.0);
                        }
                        if let Some(error) = &self.account.last_error {
                            ui.label(RichText::new(error).size(12.0).color(RED));
                            ui.add_space(8.0);
                        }
                        let sign_out_button = egui::Button::new(
                            RichText::new("Sign out").strong().color(Color32::WHITE),
                        )
                        .fill(Color32::from_rgb(120, 53, 70))
                        .stroke(Stroke::NONE)
                        .corner_radius(egui::CornerRadius::same(7));
                        if ui.add(sign_out_button).clicked() {
                            self.sign_out();
                        }
                    });
                }
                None => {
                    panel(&mut columns[0], "Sign in or create an account", |ui| {
                        ui.horizontal(|ui| {
                            let sign_in = ui.add(primary_tab_button(
                                "Sign in",
                                self.account.form.mode == AuthMode::SignIn,
                            ));
                            let sign_up = ui.add(primary_tab_button(
                                "Create account",
                                self.account.form.mode == AuthMode::SignUp,
                            ));
                            if sign_in.clicked() {
                                self.account.form.mode = AuthMode::SignIn;
                            }
                            if sign_up.clicked() {
                                self.account.form.mode = AuthMode::SignUp;
                            }
                        });
                        ui.add_space(14.0);

                        ui.label(RichText::new("Email").size(12.0).color(MUTED));
                        ui.add_space(4.0);
                        ui.add(
                            egui::TextEdit::singleline(&mut self.account.form.email)
                                .hint_text("you@example.com")
                                .desired_width(f32::INFINITY)
                                .background_color(FIELD_BG),
                        );
                        ui.add_space(10.0);

                        ui.label(RichText::new("Password").size(12.0).color(MUTED));
                        ui.add_space(4.0);
                        let password_response = ui.add(
                            egui::TextEdit::singleline(&mut self.account.form.password)
                                .hint_text("At least six characters")
                                .password(true)
                                .desired_width(f32::INFINITY)
                                .background_color(FIELD_BG),
                        );
                        let enter_pressed = password_response.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        ui.add_space(14.0);

                        let label = match self.account.form.mode {
                            AuthMode::SignIn => "Sign in",
                            AuthMode::SignUp => "Create account",
                        };
                        let submit = ui.add_sized([140.0, 32.0], primary_button(label));
                        if submit.clicked() || enter_pressed {
                            self.begin_sign_in();
                        }
                        if self.account.form.in_flight {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("Contacting Firebase\u{2026}")
                                    .size(11.0)
                                    .color(MUTED),
                            );
                        }
                        if let Some(error) = &self.account.last_error {
                            ui.add_space(10.0);
                            ui.label(RichText::new(error).size(12.0).color(RED));
                        }
                        if let Some(status) = &self.account.last_status {
                            ui.add_space(10.0);
                            ui.label(RichText::new(status).size(12.0).color(GREEN));
                        }
                        ui.add_space(14.0);
                        ui.label(
                            RichText::new(
                                "Dayflow signs in directly with Firebase Auth. Your ID token lives in the Windows Credential Manager.",
                            )
                            .size(11.0)
                            .color(MUTED),
                        );
                    });
                }
            }

            panel(&mut columns[1], "Notification settings", |ui| {
                ui.checkbox(
                    &mut self.notification_prefs_draft.enabled,
                    "Fire Windows toasts for scheduled reminders",
                );
                ui.add_space(10.0);
                ui.label(
                    RichText::new("Default lead (minutes before due)").size(12.0).color(MUTED),
                );
                ui.add_space(4.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.notification_prefs_draft.lead_minutes_input)
                        .hint_text("0")
                        .desired_width(120.0)
                        .background_color(FIELD_BG),
                );
                ui.add_space(10.0);
                ui.label(
                    RichText::new("Quiet hours (HH:MM, leave blank to disable)")
                        .size(12.0)
                        .color(MUTED),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.notification_prefs_draft.quiet_from)
                            .hint_text("22:00")
                            .desired_width(120.0)
                            .background_color(FIELD_BG),
                    );
                    ui.label(RichText::new(" → ").color(MUTED));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.notification_prefs_draft.quiet_to)
                            .hint_text("07:00")
                            .desired_width(120.0)
                            .background_color(FIELD_BG),
                    );
                });
                ui.add_space(12.0);
                if ui.add(primary_button("Save preferences")).clicked() {
                    if let Err(error) = self.save_notification_prefs() {
                        self.notification_status = Some(error);
                    }
                }
                ui.add_space(6.0);
                if let Some(status) = &self.notification_status {
                    ui.label(RichText::new(status).size(11.0).color(GREEN));
                }
                ui.add_space(10.0);
                ui.label(
                    RichText::new(
                        "Reminders fire on a 30-second polling thread. Quiet hours defer a reminder to the end of the window. Toasts use the bundled PowerShell AppUserModelId for now; a custom AppUserModelId is planned.",
                    )
                    .size(10.5)
                    .color(MUTED),
                );
            });
        });
    }
}

impl eframe::App for DayflowApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_sync_results();

        self.sidebar(ctx);
        self.topbar(ctx);

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::same(26)))
            .show(ctx, |ui| {
                if let Some(error) = self.store.last_error() {
                    ui.colored_label(RED, error);
                    ui.add_space(10.0);
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    match self.page {
                        Page::Overview => self.overview(ui),
                        Page::Calendar => self.calendar_page(ui),
                        Page::Tasks => self.tasks_page(ui),
                        Page::Boards => self.boards_page(ui),
                        Page::Notes => self.notes_page(ui),
                        Page::Money => self.money_page(ui),
                        Page::Routines => self.routines_page(ui),
                        Page::Account => self.account_page(ui),
                    }
                });
            });
    }
}

// ----------------------------------------------------------- helpers below
fn schedule_strings(
    schedule_enabled: bool,
    date: &str,
    time: &str,
    lead_minutes: i64,
) -> (Option<String>, Option<String>) {
    if !schedule_enabled {
        return (None, None);
    }
    let due = match db::combine_local_date_time(date, time) {
        Ok(Some(value)) => value,
        _ => return (None, None),
    };
    let reminder = if lead_minutes <= 0 {
        Some(due.clone())
    } else {
        let offset = chrono::Duration::minutes(lead_minutes);
        let parsed = chrono::DateTime::parse_from_rfc3339(&due)
            .ok()
            .map(|dt| dt.with_timezone(&chrono::Utc) - offset)
            .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        parsed
    };
    (Some(due), reminder)
}

fn validate_hhmm(raw: &str) -> Result<(), String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(());
    }
    let parts: Vec<&str> = raw.split(':').collect();
    if parts.len() != 2 {
        return Err("Time should look like 09:30 or 22:00.".to_string());
    }
    let hour: u32 = parts[0]
        .parse()
        .map_err(|_| "Hours must be 0-23.".to_string())?;
    let minute: u32 = parts[1]
        .parse()
        .map_err(|_| "Minutes must be 0-59.".to_string())?;
    if hour > 23 || minute > 59 {
        return Err("Hours 0-23, minutes 0-59.".to_string());
    }
    Ok(())
}

fn parse_local_date(raw: &str) -> Result<NaiveDate, String> {
    NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d")
        .map_err(|_| "Date should look like 2026-12-09.".to_string())
}

fn advance_month(year: &mut i32, month: &mut u32, by: i32) {
    let total = *year as i64 * 12 + (*month as i64 - 1) + by as i64;
    let new_year = (total.div_euclid(12)) as i32;
    let new_month = (total.rem_euclid(12) + 1) as u32;
    *year = new_year;
    *month = new_month;
}

fn month_name(_year: i32, month: u32) -> &'static str {
    match month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "?",
    }
}

fn render_month_grid(
    ui: &mut egui::Ui,
    year: i32,
    month: u32,
    tasks: &[db::Task],
) {
    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap();
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
            if leap {
                29
            } else {
                28
            }
        }
        _ => 30,
    };
    let weekday = first.weekday().num_days_from_sunday() as i32;

    let mut day_to_tasks: std::collections::HashMap<u32, Vec<&db::Task>> =
        std::collections::HashMap::new();
    for task in tasks {
        if let Some(iso) = &task.due_at {
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(iso) {
                let local = dt.with_timezone(&Local).date_naive();
                if local.year() == year && local.month() == month {
                    day_to_tasks.entry(local.day()).or_default().push(task);
                }
            }
        }
    }

    ui.columns(7, |cols| {
        let weekday_titles = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        for (idx, title) in weekday_titles.iter().enumerate() {
            cols[idx].label(RichText::new(*title).size(11.0).strong().color(MUTED));
        }
    });

    let mut day = 1u32;
    let total_cells = ((weekday as u32 + days_in_month + 6) / 7) * 7;
    let mut row = 0;
    while day <= days_in_month || row * 7 < total_cells {
        ui.horizontal(|ui| {
            for col in 0..7 {
                let cell_index = row * 7 + col;
                let day_value = if cell_index < weekday as u32 {
                    None
                } else {
                    let candidate = cell_index - weekday as u32 + 1;
                    if candidate >= 1 && candidate <= days_in_month {
                        Some(candidate)
                    } else {
                        None
                    }
                };

                ui.allocate_ui(Vec2::new(110.0, 78.0), |ui| {
                    egui::Frame::new()
                        .fill(PANEL_ALT)
                        .stroke(Stroke::new(STROKE_W, Color32::from_rgb(31, 45, 70)))
                        .corner_radius(egui::CornerRadius::same(6))
                        .inner_margin(egui::Margin::same(6))
                        .show(ui, |ui| {
                            if let Some(d) = day_value {
                                let today = Local::now().date_naive();
                                let is_today = today.year() == year
                                    && today.month() == month
                                    && today.day() == d;
                                let label_color = if is_today { BLUE } else { WHITE };
                                ui.label(
                                    RichText::new(d.to_string())
                                        .strong()
                                        .size(13.0)
                                        .color(label_color),
                                );
                                if let Some(items) = day_to_tasks.get(&d) {
                                    for task in items.iter().take(3) {
                                        let name = if task.title.len() > 18 {
                                            format!("{}\u{2026}", &task.title[..18])
                                        } else {
                                            task.title.clone()
                                        };
                                        let dot = if task.done { MUTED } else { GREEN };
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new("\u{25CF}").size(8.0).color(dot));
                                            ui.label(
                                                RichText::new(name).size(11.0).color(MUTED),
                                            );
                                        });
                                    }
                                    if items.len() > 3 {
                                        ui.label(
                                            RichText::new(format!("+{} more", items.len() - 3))
                                                .size(10.0)
                                                .color(MUTED),
                                        );
                                    }
                                }
                            }
                        });
                });
            }
        });
        row += 1;
        day = days_in_month + 1;
    }
}

fn render_note_tree(
    ui: &mut egui::Ui,
    note: &db::NoteRow,
    all_notes: &[db::NoteRow],
    selected: &mut Option<i64>,
) {
    let is_selected = *selected == Some(note.id);
    let fill = if is_selected { Color32::from_rgb(34, 61, 112) } else { PANEL_ALT };
    let button = egui::Button::new(
        RichText::new(format!(
            "{} {}",
            if note.kind == db::NoteKind::Folder { "\u{1F4C1}" } else { "\u{1F4C4}" },
            if note.name.is_empty() { "(untitled)" } else { &note.name }
        ))
        .color(WHITE)
        .size(13.0),
    )
    .fill(fill)
    .stroke(Stroke::NONE)
    .corner_radius(egui::CornerRadius::same(6))
    .min_size(Vec2::new(220.0, 30.0));
    if ui.add(button).clicked() {
        *selected = Some(note.id);
    }
    if note.kind == db::NoteKind::Folder {
        // Children of this folder, resolved from the flat list we already
        // loaded so we don't hit the database once per folder per frame.
        let children: Vec<db::NoteRow> = all_notes
            .iter()
            .filter(|candidate| candidate.parent_id == Some(note.id))
            .cloned()
            .collect();
        for child in children {
            ui.indent(child.id, |ui| {
                render_note_tree(ui, &child, all_notes, selected);
            });
        }
    }
}

fn render_markdown_preview(ui: &mut egui::Ui, source: &str) {
    panel(ui, "Preview", |ui| {
        for line in source.lines() {
            if line.starts_with("# ") {
                ui.label(
                    RichText::new(&line[2..]).strong().size(20.0).color(WHITE),
                );
            } else if line.starts_with("## ") {
                ui.label(
                    RichText::new(&line[3..]).strong().size(16.5).color(WHITE),
                );
            } else if line.starts_with("### ") {
                ui.label(
                    RichText::new(&line[4..]).strong().size(14.5).color(WHITE),
                );
            } else if let Some(stripped) = line.strip_prefix("- ") {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("\u{2022}").size(13.0).color(BLUE));
                    ui.label(RichText::new(stripped).size(13.0).color(WHITE));
                });
            } else if let Some(stripped) = line.strip_prefix("> ") {
                ui.indent("quote", |ui| {
                    ui.label(
                        RichText::new(format!("\u{201C}{stripped}\u{201D}"))
                            .size(12.0)
                            .color(MUTED),
                    );
                });
            } else if line.trim().is_empty() {
                ui.add_space(4.0);
            } else {
                ui.label(RichText::new(line).size(13.0).color(WHITE));
            }
        }
    });
}

fn card_tile(ui: &mut egui::Ui, card: &db::BoardCard, mut on_move: impl FnMut(i8)) {
    egui::Frame::new()
        .fill(PANEL_ALT)
        .stroke(Stroke::new(STROKE_W, Color32::from_rgb(36, 51, 75)))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.label(RichText::new(&card.title).strong().size(13.0).color(WHITE));
            if !card.body.is_empty() {
                ui.label(RichText::new(&card.body).size(11.0).color(MUTED));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(small_button("◀")).clicked() {
                    on_move(-1);
                }
                if ui.add(small_button("▶")).clicked() {
                    on_move(1);
                }
                ui.label(
                    RichText::new(format!("#{} · col {}", card.position + 1, card.column_id))
                        .size(9.5)
                        .color(MUTED),
                );
            });
        });
}

fn task_row(ui: &mut egui::Ui, task: &db::Task, mut on_change: impl FnMut(bool)) {
    ui.horizontal(|ui| {
        let mut done = task.done;
        if ui.checkbox(&mut done, "").changed() {
            on_change(done);
        }
        let text = if task.done {
            RichText::new(&task.title).strikethrough().color(MUTED)
        } else {
            RichText::new(&task.title).color(WHITE)
        };
        ui.label(text);
    });
}

fn tasks_meta(ui: &mut egui::Ui, task: &db::Task) {
    ui.horizontal(|ui| {
        let sync_label = if task.synced { "synced" } else { "pending sync" };
        let sync_color = if task.synced { GREEN } else { MUTED };
        ui.label(RichText::new(sync_label).size(10.0).color(sync_color));
        if let Some(label) = due_label(&task.due_at) {
            ui.add_space(8.0);
            ui.label(RichText::new(label).size(10.0).color(MUTED));
        }
        if let Some(label) = reminder_label(&task.reminder_at, task.notified) {
            ui.add_space(8.0);
            ui.label(RichText::new(label).size(10.0).color(if task.notified { MUTED } else { BLUE }));
        }
    });
}

fn due_label(iso: &Option<String>) -> Option<String> {
    let iso = iso.as_deref()?;
    let dt = chrono::DateTime::parse_from_rfc3339(iso).ok()?;
    Some(format!("due {}", dt.with_timezone(&Local).format("%a %d %b %H:%M")))
}

fn reminder_label(iso: &Option<String>, notified: bool) -> Option<String> {
    let iso = iso.as_deref()?;
    let dt = chrono::DateTime::parse_from_rfc3339(iso).ok()?;
    let prefix = if notified { "reminded" } else { "reminds" };
    Some(format!("{} {}", prefix, dt.with_timezone(&Local).format("%a %d %b %H:%M")))
}

fn schedule_form(ui: &mut egui::Ui, enabled: &mut bool, date: &mut String, time: &mut String) {
    let mut toggle = *enabled;
    if ui.checkbox(&mut toggle, "Schedule a reminder").changed() {
        *enabled = toggle;
        if *enabled && date.is_empty() {
            *date = Local::now().date_naive().format("%Y-%m-%d").to_string();
            *time = "09:00".to_string();
        }
    }
    if *enabled {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Date").size(11.0).color(MUTED));
            ui.add_space(6.0);
            ui.add(
                egui::TextEdit::singleline(date)
                    .hint_text("YYYY-MM-DD")
                    .desired_width(140.0)
                    .background_color(FIELD_BG),
            );
            ui.add_space(8.0);
            ui.label(RichText::new("Time").size(11.0).color(MUTED));
            ui.add_space(6.0);
            ui.add(
                egui::TextEdit::singleline(time)
                    .hint_text("HH:MM")
                    .desired_width(110.0)
                    .background_color(FIELD_BG),
            );
        });
    }
}

fn panel<R>(ui: &mut egui::Ui, title: &str, add_contents: impl FnOnce(&mut egui::Ui) -> R) {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(STROKE_W, Color32::from_rgb(39, 53, 75)))
        .corner_radius(egui::CornerRadius::same(12))
        .inner_margin(egui::Margin::same(17))
        .show(ui, |ui| {
            ui.label(RichText::new(title).size(15.0).strong().color(WHITE));
            ui.add_space(13.0);
            add_contents(ui);
        });
}

fn stat_card(ui: &mut egui::Ui, title: &str, value: &str, detail: &str) {
    panel(ui, title, |ui| {
        ui.label(RichText::new(value).size(25.0).strong().color(WHITE));
        ui.add_space(3.0);
        ui.label(RichText::new(detail).size(11.0).color(MUTED));
    });
}

fn stat_inline(ui: &mut egui::Ui, title: &str, value: String, color: Color32) {
    ui.vertical(|ui| {
        ui.label(RichText::new(title).size(11.0).color(MUTED));
        ui.label(RichText::new(value).strong().size(20.0).color(color));
    });
}

fn primary_button(label: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
        .fill(BLUE)
        .stroke(Stroke::NONE)
        .corner_radius(egui::CornerRadius::same(7))
}

fn primary_tab_button(label: &str, active: bool) -> egui::Button<'static> {
    let fill = if active { BLUE } else { PANEL_ALT };
    egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
        .fill(fill)
        .stroke(Stroke::NONE)
        .corner_radius(egui::CornerRadius::same(7))
        .min_size(Vec2::new(120.0, 30.0))
}

fn small_button(label: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(label).size(11.0).color(Color32::WHITE))
        .fill(PANEL_ALT)
        .stroke(Stroke::NONE)
        .corner_radius(egui::CornerRadius::same(6))
        .min_size(Vec2::new(40.0, 22.0))
}

fn empty_state(ui: &mut egui::Ui, title: &str, description: &str) {
    ui.add_space(12.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(title).size(14.0).strong().color(WHITE));
        ui.add_space(4.0);
        ui.label(RichText::new(description).size(11.0).color(MUTED));
    });
    ui.add_space(12.0);
}

fn feature_line(ui: &mut egui::Ui, icon: &str, title: &str, description: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon).size(17.0).color(Color32::from_rgb(105, 155, 255)));
        ui.vertical(|ui| {
            ui.label(RichText::new(title).size(13.0).strong().color(WHITE));
            ui.label(RichText::new(description).size(11.0).color(MUTED));
        });
    });
    ui.add_space(10.0);
}

// Worker opens its own rusqlite connection through `db::Store::open_already_prepared`,
// so the UI side never needs to share or clone its own Store.

fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.dark_mode = true;
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = Color32::from_rgb(9, 14, 24);
    visuals.faint_bg_color = PANEL;
    visuals.widgets.noninteractive.bg_fill = PANEL;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(STROKE_W, WHITE);
    visuals.widgets.inactive.bg_fill = PANEL_ALT;
    visuals.widgets.inactive.fg_stroke = Stroke::new(STROKE_W, WHITE);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(39, 56, 83);
    visuals.widgets.hovered.fg_stroke = Stroke::new(STROKE_W, WHITE);
    visuals.widgets.active.bg_fill = BLUE;
    visuals.selection.bg_fill = BLUE;
    visuals.selection.stroke = Stroke::new(STROKE_W, WHITE);
    ctx.set_visuals(visuals);
}

fn spawn_sync_worker(initial_session: Option<firebase::AuthSession>) -> Sender<SyncMessage> {
    let (tx, rx) = channel::<SyncMessage>();
    let writer = tx.clone();
    std::thread::spawn(move || {
        let mut session = initial_session;
        let project_dirs = directories::ProjectDirs::from("com", "Dayflow", "Dayflow");
        let store = match open_sync_store(project_dirs.as_ref()) {
            Ok(store) => Some(store),
            Err(_) => None,
        };

        loop {
            std::thread::sleep(std::time::Duration::from_millis(800));
            refresh_session_from_disk(&mut session);

            let Some(store) = store.as_ref() else {
                continue;
            };
            let pending = match store.unsynced_tasks() {
                Ok(tasks) => tasks,
                Err(_) => continue,
            };
            let pending_boards = match store.unsynced_boards() {
                Ok(boards) => boards,
                Err(_) => continue,
            };
            if pending.is_empty() && pending_boards.is_empty() {
                continue;
            }
            let Some(active_session) = session.as_ref().cloned() else {
                continue;
            };
            let client = match firebase::client() {
                Ok(client) => client,
                Err(_) => continue,
            };

            for task in &pending {
                let outcome = firebase::push_task(
                    &firebase::CONFIG,
                    &client,
                    &active_session,
                    &task.doc_id,
                    &task.title,
                    task.done,
                    &task.updated_at,
                );
                if outcome.is_err() {
                    if let Err(error) = ensure_session_valid(&mut session) {
                        let _ = writer.send(SyncMessage::Result {
                            task_id: task.id,
                            outcome: Err(format!("{error} (task not synced this round)")),
                        });
                        continue;
                    }
                }
                let _ = writer.send(SyncMessage::Result {
                    task_id: task.id,
                    outcome: outcome.clone(),
                });
            }

            for board in &pending_boards {
                let columns = match store.board_snapshot(board.id) {
                    Ok(columns) => columns,
                    Err(_) => continue,
                };
                let outcome = firebase::push_board(
                    &firebase::CONFIG,
                    &client,
                    &active_session,
                    &board.doc_id,
                    &board.name,
                    board.archived,
                    &board.updated_at,
                    &columns,
                );
                if outcome.is_err() {
                    if let Err(error) = ensure_session_valid(&mut session) {
                        let _ = writer.send(SyncMessage::BoardResult {
                            board_id: board.id,
                            outcome: Err(format!("{error} (board not synced this round)")),
                        });
                        continue;
                    }
                }
                let _ = writer.send(SyncMessage::BoardResult {
                    board_id: board.id,
                    outcome: outcome.clone(),
                });
            }
        }
    });
    // Drain the receiver in a tiny thread so the worker doesn't deadlock.
    std::thread::spawn(move || {
        while rx.recv().is_ok() {}
    });
    tx
}

fn open_sync_store(
    project_dirs: Option<&directories::ProjectDirs>,
) -> Result<db::Store, String> {
    use std::path::PathBuf;
    let dirs = project_dirs.ok_or_else(|| "no project dirs".to_string())?;
    let dir = dirs.data_dir();
    std::fs::create_dir_all(dir).map_err(|e| format!("{e}"))?;
    let path: PathBuf = dir.join("dayflow.db");
    let conn = rusqlite::Connection::open(&path).map_err(|e| format!("{e}"))?;
    db::Store::open_already_prepared(conn).map_err(|e| format!("{e}"))
}

fn refresh_session_from_disk(
    session: &mut Option<firebase::AuthSession>,
) {
    if let Ok(Some(loaded)) = credentials::load(None) {
        *session = Some(loaded);
    }
}

fn ensure_session_valid(
    session: &mut Option<firebase::AuthSession>,
) -> Result<(), String> {
    let Some(active) = session.as_ref() else {
        return Err("No active session".to_string());
    };
    let now = firebase::now_seconds();
    if active.expires_at > now + 30 {
        return Ok(());
    }
    let client = firebase::client()?;
    let refreshed = firebase::refresh(
        &firebase::CONFIG,
        &client,
        &active.refresh_token,
        &active.email,
    )?;
    credentials::save(&refreshed)?;
    *session = Some(refreshed);
    Ok(())
}

fn main() -> eframe::Result<()> {
    let viewport = egui::ViewportBuilder::default()
        .with_title("Dayflow")
        .with_inner_size([1180.0, 760.0])
        .with_min_inner_size([980.0, 640.0])
        .with_app_id("com.dayflow.dayflow.desktop");

    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        vsync: true,
        ..Default::default()
    };

    let session = credentials::load(None).ok().flatten();
    let sync_tx = spawn_sync_worker(session.clone());
    reminders::spawn_worker();

    eframe::run_native(
        "Dayflow",
        options,
        Box::new(move |cc| {
            let mut app = DayflowApp::new(cc);
            app.account.session = session.clone();
            let _ = sync_tx.send(SyncMessage::SessionChanged);
            Ok(Box::new(app))
        }),
    )
}
