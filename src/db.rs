use chrono::{DateTime, Local, NaiveDate, SecondsFormat, TimeZone, Utc};
use directories::ProjectDirs;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::PathBuf;

#[derive(Clone)]
pub struct Task {
    pub id: i64,
    pub doc_id: String,
    pub title: String,
    pub done: bool,
    pub due_at: Option<String>,
    pub reminder_at: Option<String>,
    pub notified: bool,
    pub updated_at: String,
    pub synced: bool,
}

#[derive(Clone, Debug)]
pub struct Board {
    pub id: i64,
    /// Stable cloud document id, assigned when the board is created so it
    /// keeps the same identity once board sync is wired up.
    pub doc_id: String,
    pub name: String,
    pub archived: bool,
    pub updated_at: String,
}

#[derive(Clone, Debug)]
pub struct BoardColumn {
    pub id: i64,
    pub board_id: i64,
    pub name: String,
    /// Ordering within the board; contiguous from zero.
    pub position: i64,
}

#[derive(Clone, Debug)]
pub struct BoardCard {
    pub id: i64,
    pub column_id: i64,
    pub board_id: i64,
    pub title: String,
    pub body: String,
    /// Ordering within the column; contiguous from zero.
    pub position: i64,
}

#[derive(Clone, Debug)]
pub struct NoteRow {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub kind: NoteKind,
    pub name: String,
    pub body: String,
    /// When the note was first created.
    pub created_at: String,
    /// When the note body was last written.
    pub updated_at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteKind {
    Folder,
    Note,
}

impl NoteKind {
    fn as_str(self) -> &'static str {
        match self {
            NoteKind::Folder => "folder",
            NoteKind::Note => "note",
        }
    }
    fn parse(value: &str) -> Self {
        if value == "folder" {
            NoteKind::Folder
        } else {
            NoteKind::Note
        }
    }
}

#[derive(Clone, Debug)]
pub struct Transaction {
    pub id: i64,
    pub kind: TransactionKind,
    pub amount: f64,
    pub category: String,
    pub note: String,
    pub occurred_at: String,
    pub updated_at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransactionKind {
    Income,
    Expense,
}

impl TransactionKind {
    fn as_str(self) -> &'static str {
        match self {
            TransactionKind::Income => "income",
            TransactionKind::Expense => "expense",
        }
    }
    fn parse(value: &str) -> Self {
        if value == "income" {
            TransactionKind::Income
        } else {
            TransactionKind::Expense
        }
    }
}

#[derive(Clone, Debug)]
pub struct Routine {
    pub id: i64,
    pub name: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug)]
pub struct RoutineRow {
    pub routine: Routine,
    pub done_today: bool,
    pub streak_days: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationPrefs {
    pub enabled: bool,
    pub lead_minutes: i64,
    pub quiet_from: Option<String>,
    pub quiet_to: Option<String>,
}

impl Default for NotificationPrefs {
    fn default() -> Self {
        NotificationPrefs {
            enabled: true,
            lead_minutes: 0,
            quiet_from: None,
            quiet_to: None,
        }
    }
}

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open() -> Result<Store, String> {
        let project_dirs = ProjectDirs::from("com", "Dayflow", "Dayflow")
            .ok_or_else(|| "Could not find a suitable application data directory".to_string())?;
        let data_dir: PathBuf = project_dirs.data_dir().to_path_buf();
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| format!("Could not create data directory: {e}"))?;
        let db_path = data_dir.join("dayflow.db");
        let conn = Connection::open(db_path)
            .map_err(|e| format!("Could not open local database: {e}"))?;
        Store::prepare(conn)
    }

    /// Opens a `Store` from a connection the caller already has. Used by the
    /// background sync worker so it can read disk without owning paths.
    pub fn open_already_prepared(connection: Connection) -> Result<Store, String> {
        Store::prepare(connection)
    }

    pub fn in_memory() -> Store {
        let conn = Connection::open_in_memory().expect("in-memory SQLite should open");
        Store::prepare(conn).expect("in-memory database should initialise")
    }

    fn prepare(conn: Connection) -> Result<Store, String> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS tasks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                doc_id TEXT NOT NULL DEFAULT '',
                title TEXT NOT NULL,
                done INTEGER NOT NULL DEFAULT 0,
                due_at TEXT,
                reminder_at TEXT,
                notified INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL DEFAULT '',
                synced INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS notification_settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS boards (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                doc_id TEXT NOT NULL DEFAULT '',
                name TEXT NOT NULL,
                archived INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL DEFAULT '',
                synced INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS board_columns (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                board_id INTEGER NOT NULL,
                name TEXT NOT NULL,
                position INTEGER NOT NULL,
                updated_at TEXT NOT NULL DEFAULT ''
            );
            CREATE TABLE IF NOT EXISTS board_cards (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                column_id INTEGER NOT NULL,
                board_id INTEGER NOT NULL,
                title TEXT NOT NULL,
                body TEXT NOT NULL DEFAULT '',
                position INTEGER NOT NULL,
                updated_at TEXT NOT NULL DEFAULT ''
            );
            CREATE INDEX IF NOT EXISTS idx_board_columns
                ON board_columns(board_id, position);
            CREATE INDEX IF NOT EXISTS idx_board_cards
                ON board_cards(board_id, column_id, position);
            CREATE TABLE IF NOT EXISTS notes (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                doc_id TEXT NOT NULL DEFAULT '',
                parent_id INTEGER,
                name TEXT NOT NULL DEFAULT '',
                kind TEXT NOT NULL CHECK(kind IN ('folder', 'note')),
                body TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL DEFAULT '',
                updated_at TEXT NOT NULL DEFAULT '',
                synced INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS transactions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                doc_id TEXT NOT NULL DEFAULT '',
                occurred_at TEXT NOT NULL DEFAULT '',
                kind TEXT NOT NULL CHECK(kind IN ('income', 'expense')),
                amount REAL NOT NULL DEFAULT 0,
                category TEXT NOT NULL DEFAULT '',
                note TEXT NOT NULL DEFAULT '',
                updated_at TEXT NOT NULL DEFAULT '',
                synced INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS routines (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                doc_id TEXT NOT NULL DEFAULT '',
                name TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT '',
                updated_at TEXT NOT NULL DEFAULT '',
                synced INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS routine_checkins (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                routine_id INTEGER NOT NULL,
                date TEXT NOT NULL,
                UNIQUE(routine_id, date)
            );",
        )
        .map_err(|e| format!("Could not initialize database: {e}"))?;

        // v0.1 -> v0.2 column additions on tasks
        ensure_column(&conn, "tasks", "doc_id", "TEXT NOT NULL DEFAULT ''")?;
        ensure_column(&conn, "tasks", "updated_at", "TEXT NOT NULL DEFAULT ''")?;
        ensure_column(&conn, "tasks", "synced", "INTEGER NOT NULL DEFAULT 0")?;
        // v0.3: schedule + reminder columns on tasks
        ensure_column(&conn, "tasks", "due_at", "TEXT")?;
        ensure_column(&conn, "tasks", "reminder_at", "TEXT")?;
        ensure_column(&conn, "tasks", "notified", "INTEGER NOT NULL DEFAULT 0")?;

        // Backfill v0.1 → v0.2 fields.
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        conn.execute(
            "UPDATE tasks SET updated_at = ?1 WHERE updated_at = '' OR updated_at IS NULL",
            params![now],
        )
        .map(|_| ())
        .map_err(|e| format!("Could not backfill task timestamps: {e}"))?;

        let missing: Vec<i64> = {
            let mut statement = conn
                .prepare("SELECT id FROM tasks WHERE doc_id = '' OR doc_id IS NULL")
                .map_err(|e| format!("Could not read tasks: {e}"))?;
            let rows = statement
                .query_map([], |row| row.get::<_, i64>(0))
                .map_err(|e| format!("Could not read tasks: {e}"))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("Could not read tasks: {e}"))?
        };
        for id in missing {
            let doc_id = uuid::Uuid::new_v4().to_string();
            conn.execute(
                "UPDATE tasks SET doc_id = ?1 WHERE id = ?2",
                params![doc_id, id],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not backfill task document id: {e}"))?;
        }

        // After all migrations succeed, seed v0.3 starter content if empty.
        seed_initial_content(&conn)?;

        Ok(Store { conn })
    }

    // ---------------------------------------------------------------- Tasks
    pub fn load_tasks(&self) -> Result<Vec<Task>, String> {
        self.query_tasks(
            "SELECT id, doc_id, title, done, due_at, reminder_at, notified, updated_at, synced
             FROM tasks
             ORDER BY (done = 1) ASC,
                      CASE WHEN due_at IS NULL OR due_at = '' THEN 1 ELSE 0 END ASC,
                      due_at ASC,
                      id DESC",
        )
    }

    pub fn add_task(
        &self,
        title: &str,
        due_at: Option<&str>,
        reminder_at: Option<&str>,
    ) -> Result<Task, String> {
        let doc_id = uuid::Uuid::new_v4().to_string();
        let updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "INSERT INTO tasks
                     (doc_id, title, done, due_at, reminder_at, notified, updated_at, synced)
                 VALUES (?1, ?2, 0, ?3, ?4, 0, ?5, 0)",
                params![doc_id, title, due_at, reminder_at, updated_at],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not save task: {e}"))?;
        let id = self.conn.last_insert_rowid();
        Ok(Task {
            id,
            doc_id,
            title: title.to_string(),
            done: false,
            due_at: due_at.map(|s| s.to_string()),
            reminder_at: reminder_at.map(|s| s.to_string()),
            notified: false,
            updated_at,
            synced: false,
        })
    }

    pub fn set_done(&self, id: i64, done: bool) -> Result<(), String> {
        let updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "UPDATE tasks SET done = ?1, updated_at = ?2, synced = 0 WHERE id = ?3",
                params![if done { 1 } else { 0 }, updated_at, id],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not update task: {e}"))
    }

    pub fn update_task_schedule(
        &self,
        id: i64,
        due_at: Option<&str>,
        reminder_at: Option<&str>,
    ) -> Result<(), String> {
        let updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        // A new schedule or reschedule enables the reminder again.
        self.conn
            .execute(
                "UPDATE tasks
                 SET due_at = ?1, reminder_at = ?2, notified = 0,
                     updated_at = ?3, synced = 0, done = 0
                 WHERE id = ?4",
                params![due_at, reminder_at, updated_at, id],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not schedule task: {e}"))
    }

    pub fn delete_task(&self, id: i64) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM tasks WHERE id = ?1", params![id])
            .map(|_| ())
            .map_err(|e| format!("Could not delete task: {e}"))
    }

    pub fn mark_synced(&self, id: i64) -> Result<(), String> {
        self.conn
            .execute("UPDATE tasks SET synced = 1 WHERE id = ?1", params![id])
            .map(|_| ())
            .map_err(|e| format!("Could not mark task as synced: {e}"))
    }

    pub fn unsynced_tasks(&self) -> Result<Vec<Task>, String> {
        self.query_tasks(
            "SELECT id, doc_id, title, done, due_at, reminder_at, notified, updated_at, synced
             FROM tasks WHERE synced = 0 ORDER BY id ASC",
        )
    }

    /// Tasks whose reminder is due but has not fired yet.
    pub fn due_reminders(&self, before_iso: &str) -> Result<Vec<Task>, String> {
        self.query_tasks(
            "SELECT id, doc_id, title, done, due_at, reminder_at, notified, updated_at, synced
             FROM tasks
             WHERE notified = 0
               AND reminder_at IS NOT NULL
               AND reminder_at != ''
               AND reminder_at <= ?1
             ORDER BY reminder_at ASC",
        )
        .map(|tasks| {
            tasks
                .into_iter()
                .filter(|task| {
                    let Some(reminder) = task.reminder_at.clone() else {
                        return false;
                    };
                    reminder <= before_iso.to_string()
                })
                .collect()
        })
    }

    pub fn mark_reminder_fired(&self, id: i64) -> Result<(), String> {
        self.conn
            .execute("UPDATE tasks SET notified = 1 WHERE id = ?1", params![id])
            .map(|_| ())
            .map_err(|e| format!("Could not mark reminder as fired: {e}"))
    }

    pub fn tasks_for_calendar_month(
        &self,
        year: i32,
        month: u32,
    ) -> Result<Vec<Task>, String> {
        let days_in_month = days_in_month(year, month);
        let start = NaiveDate::from_ymd_opt(year, month, 1)
            .ok_or_else(|| "Invalid year/month".to_string())?
            .and_hms_opt(0, 0, 0)
            .unwrap();
        let end = NaiveDate::from_ymd_opt(year, month, days_in_month)
            .ok_or_else(|| "Invalid year/month".to_string())?
            .and_hms_opt(23, 59, 59)
            .unwrap();
        let start_utc = Local.from_local_datetime(&start).unwrap().with_timezone(&Utc);
        let end_utc = Local.from_local_datetime(&end).unwrap().with_timezone(&Utc);
        let start_iso = start_utc.to_rfc3339_opts(SecondsFormat::Secs, true);
        let end_iso = end_utc.to_rfc3339_opts(SecondsFormat::Secs, true);

        self.query_tasks(
            "SELECT id, doc_id, title, done, due_at, reminder_at, notified, updated_at, synced
             FROM tasks
             WHERE due_at IS NOT NULL AND due_at != ''
               AND due_at >= ?1 AND due_at <= ?2
             ORDER BY due_at ASC",
        )
        .map(|tasks| {
            tasks
                .into_iter()
                .filter(|task| match &task.due_at {
                    Some(value) => value >= &start_iso && value <= &end_iso,
                    None => false,
                })
                .collect()
        })
    }

    fn query_tasks(&self, sql: &str) -> Result<Vec<Task>, String> {
        let mut statement = self
            .conn
            .prepare(sql)
            .map_err(|e| format!("Could not load tasks: {e}"))?;
        let rows = statement
            .query_map([], |row| {
                Ok(Task {
                    id: row.get(0)?,
                    doc_id: row.get(1)?,
                    title: row.get(2)?,
                    done: row.get::<_, i64>(3)? != 0,
                    due_at: row.get(4)?,
                    reminder_at: row.get(5)?,
                    notified: row.get::<_, i64>(6)? != 0,
                    updated_at: row.get(7)?,
                    synced: row.get::<_, i64>(8)? != 0,
                })
            })
            .map_err(|e| format!("Could not load tasks: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Could not load tasks: {e}"))
    }

    // ----------------------------------------------------------- Email cache
    pub fn last_email(&self) -> Option<String> {
        self.conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'last_email'",
                [],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .filter(|value| !value.is_empty())
    }

    pub fn set_last_email(&self, email: &str) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO settings (key, value) VALUES ('last_email', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![email],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not save account details: {e}"))
    }

    // ---------------------------------------------------- Notification prefs
    pub fn load_notification_prefs(&self) -> NotificationPrefs {
        let mut prefs = NotificationPrefs::default();
        let entries: Vec<(String, String)> = self
            .conn
            .prepare("SELECT key, value FROM notification_settings")
            .ok()
            .map(|mut statement| {
                statement
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                    .ok()
                    .map(|rows| rows.filter_map(Result::ok).collect::<Vec<_>>())
                    .unwrap_or_default()
            })
            .unwrap_or_default();

        let map: std::collections::HashMap<String, String> = entries.into_iter().collect();
        prefs.enabled = map
            .get("enabled")
            .map(|value| value == "1")
            .unwrap_or(true);
        prefs.lead_minutes = map
            .get("lead_minutes")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        if prefs.lead_minutes < 0 {
            prefs.lead_minutes = 0;
        }
        prefs.quiet_from = map
            .get("quiet_from")
            .filter(|value| !value.is_empty())
            .cloned();
        prefs.quiet_to = map
            .get("quiet_to")
            .filter(|value| !value.is_empty())
            .cloned();
        prefs
    }

    pub fn save_notification_prefs(&self, prefs: &NotificationPrefs) -> Result<(), String> {
        let pairs: [(&str, String); 4] = [
            (
                "enabled",
                if prefs.enabled { "1".to_string() } else { "0".to_string() },
            ),
            ("lead_minutes", prefs.lead_minutes.to_string()),
            ("quiet_from", prefs.quiet_from.clone().unwrap_or_default()),
            ("quiet_to", prefs.quiet_to.clone().unwrap_or_default()),
        ];
        for (key, value) in pairs.iter() {
            self.conn
                .execute(
                    "INSERT INTO notification_settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![*key, *value],
                )
                .map(|_| ())
                .map_err(|e| format!("Could not save preferences: {e}"))?;
        }
        Ok(())
    }

    // ---------------------------------------------------------------- Boards
    pub fn list_boards(&self) -> Result<Vec<Board>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT id, doc_id, name, archived, updated_at
                 FROM boards ORDER BY id ASC",
            )
            .map_err(|e| format!("Could not read boards: {e}"))?;
        let rows = statement
            .query_map([], |row| {
                Ok(Board {
                    id: row.get(0)?,
                    doc_id: row.get(1)?,
                    name: row.get(2)?,
                    archived: row.get::<_, i64>(3)? != 0,
                    updated_at: row.get(4)?,
                })
            })
            .map_err(|e| format!("Could not read boards: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Could not read boards: {e}"))
    }

    pub fn create_board(&self, name: &str) -> Result<Board, String> {
        let doc_id = uuid::Uuid::new_v4().to_string();
        let updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "INSERT INTO boards (doc_id, name, archived, updated_at, synced)
                 VALUES (?1, ?2, 0, ?3, 0)",
                params![doc_id, name, updated_at],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not create board: {e}"))?;
        let id = self.conn.last_insert_rowid();
        Ok(Board {
            id,
            doc_id,
            name: name.to_string(),
            archived: false,
            updated_at,
        })
    }

    pub fn rename_board(&self, id: i64, name: &str) -> Result<(), String> {
        let updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "UPDATE boards SET name = ?1, updated_at = ?2, synced = 0 WHERE id = ?3",
                params![name, updated_at, id],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not rename board: {e}"))
    }

    pub fn archive_board(&self, id: i64) -> Result<(), String> {
        let updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "UPDATE boards SET archived = 1, updated_at = ?1 WHERE id = ?2",
                params![updated_at, id],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not archive board: {e}"))
    }

    pub fn list_columns(&self, board_id: i64) -> Result<Vec<BoardColumn>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT id, board_id, name, position
                 FROM board_columns
                 WHERE board_id = ?1
                 ORDER BY position ASC, id ASC",
            )
            .map_err(|e| format!("Could not read columns: {e}"))?;
        let rows = statement
            .query_map(params![board_id], |row| {
                Ok(BoardColumn {
                    id: row.get(0)?,
                    board_id: row.get(1)?,
                    name: row.get(2)?,
                    position: row.get(3)?,
                })
            })
            .map_err(|e| format!("Could not read columns: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Could not read columns: {e}"))
    }

    pub fn create_column(
        &self,
        board_id: i64,
        name: &str,
        position: i64,
    ) -> Result<BoardColumn, String> {
        let updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "INSERT INTO board_columns (board_id, name, position, updated_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![board_id, name, position, updated_at],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not create column: {e}"))?;
        let id = self.conn.last_insert_rowid();
        self.touch_board(board_id)?;
        Ok(BoardColumn {
            id,
            board_id,
            name: name.to_string(),
            position,
        })
    }

    pub fn rename_column(&self, id: i64, name: &str) -> Result<(), String> {
        let updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "UPDATE board_columns SET name = ?1, updated_at = ?2 WHERE id = ?3",
                params![name, updated_at, id],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not rename column: {e}"))?;
        if let Some(board_id) = self.board_of_column(id)? {
            self.touch_board(board_id)?;
        }
        Ok(())
    }

    pub fn delete_column(&self, id: i64) -> Result<(), String> {
        let board_id = self.board_of_column(id)?;
        let mut statement = self
            .conn
            .prepare("DELETE FROM board_cards WHERE column_id = ?1")
            .map_err(|e| format!("Could not delete column: {e}"))?;
        statement
            .execute(params![id])
            .map(|_| ())
            .map_err(|e| format!("Could not delete column: {e}"))?;
        self.conn
            .execute("DELETE FROM board_columns WHERE id = ?1", params![id])
            .map(|_| ())
            .map_err(|e| format!("Could not delete column: {e}"))?;
        if let Some(board_id) = board_id {
            self.touch_board(board_id)?;
        }
        Ok(())
    }

    /// Marks a board dirty so the sync worker pushes it again.
    fn touch_board(&self, board_id: i64) -> Result<(), String> {
        let updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "UPDATE boards SET updated_at = ?1, synced = 0 WHERE id = ?2",
                params![updated_at, board_id],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not queue board for sync: {e}"))
    }

    fn board_of_column(&self, column_id: i64) -> Result<Option<i64>, String> {
        self.conn
            .query_row(
                "SELECT board_id FROM board_columns WHERE id = ?1",
                params![column_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("Could not resolve column board: {e}"))
    }

    fn board_of_card(&self, card_id: i64) -> Result<Option<i64>, String> {
        self.conn
            .query_row(
                "SELECT board_id FROM board_cards WHERE id = ?1",
                params![card_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("Could not resolve card board: {e}"))
    }

    /// Every card on a board, ordered by column then position.
    pub fn list_board_cards(&self, board_id: i64) -> Result<Vec<BoardCard>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT id, column_id, board_id, title, body, position
                 FROM board_cards
                 WHERE board_id = ?1
                 ORDER BY column_id ASC, position ASC, id ASC",
            )
            .map_err(|e| format!("Could not read cards: {e}"))?;
        let rows = statement
            .query_map(params![board_id], |row| {
                Ok(BoardCard {
                    id: row.get(0)?,
                    column_id: row.get(1)?,
                    board_id: row.get(2)?,
                    title: row.get(3)?,
                    body: row.get(4)?,
                    position: row.get(5)?,
                })
            })
            .map_err(|e| format!("Could not read cards: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Could not read cards: {e}"))
    }

    pub fn list_cards(&self, column_id: i64) -> Result<Vec<BoardCard>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT id, column_id, board_id, title, body, position
                 FROM board_cards
                 WHERE column_id = ?1
                 ORDER BY position ASC, id ASC",
            )
            .map_err(|e| format!("Could not read cards: {e}"))?;
        let rows = statement
            .query_map(params![column_id], |row| {
                Ok(BoardCard {
                    id: row.get(0)?,
                    column_id: row.get(1)?,
                    board_id: row.get(2)?,
                    title: row.get(3)?,
                    body: row.get(4)?,
                    position: row.get(5)?,
                })
            })
            .map_err(|e| format!("Could not read cards: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Could not read cards: {e}"))
    }

    pub fn create_card(
        &self,
        column_id: i64,
        board_id: i64,
        title: &str,
        body: &str,
        position: i64,
    ) -> Result<BoardCard, String> {
        let updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "INSERT INTO board_cards
                     (column_id, board_id, title, body, position, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![column_id, board_id, title, body, position, updated_at],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not create card: {e}"))?;
        let id = self.conn.last_insert_rowid();
        self.touch_board(board_id)?;
        Ok(BoardCard {
            id,
            column_id,
            board_id,
            title: title.to_string(),
            body: body.to_string(),
            position,
        })
    }

    pub fn update_card(&self, id: i64, title: &str, body: &str) -> Result<(), String> {
        let updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "UPDATE board_cards SET title = ?1, body = ?2, updated_at = ?3 WHERE id = ?4",
                params![title, body, updated_at, id],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not update card: {e}"))?;
        if let Some(board_id) = self.board_of_card(id)? {
            self.touch_board(board_id)?;
        }
        Ok(())
    }

    pub fn delete_card(&self, id: i64) -> Result<(), String> {
        let board_id = self.board_of_card(id)?;
        self.conn
            .execute("DELETE FROM board_cards WHERE id = ?1", params![id])
            .map(|_| ())
            .map_err(|e| format!("Could not delete card: {e}"))?;
        if let Some(board_id) = board_id {
            self.touch_board(board_id)?;
        }
        Ok(())
    }

    /// Move a card to a new column and position. Re-numbers positions in both
    /// the old and new columns to keep them contiguous.
    pub fn move_card(
        &self,
        card_id: i64,
        new_column_id: i64,
        new_position: i64,
    ) -> Result<(), String> {
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| format!("Could not move card: {e}"))?;

        let (old_column_id, old_position, board_id): (i64, i64, i64) = tx
            .query_row(
                "SELECT column_id, position, board_id FROM board_cards WHERE id = ?1",
                params![card_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(|e| format!("Could not load card: {e}"))?;
        let _ = old_position; // positions are renumbered below

        if old_column_id == new_column_id {
            tx.execute(
                "UPDATE board_cards SET position = ?1, updated_at = ?2
                 WHERE id = ?3",
                params![new_position, now, card_id],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not reorder card: {e}"))?;
            renumber_column(&tx, new_column_id)?;
        } else {
            tx.execute(
                "UPDATE board_cards SET column_id = ?1, position = ?2, updated_at = ?3
                 WHERE id = ?4",
                params![new_column_id, new_position, now, card_id],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not move card: {e}"))?;
            renumber_column(&tx, old_column_id)?;
            renumber_column(&tx, new_column_id)?;
        }

        tx.commit()
            .map_err(|e| format!("Could not finalize move: {e}"))?;
        self.touch_board(board_id)?;
        Ok(())
    }

    // ------------------------------------------------------- Board sync queue
    /// Boards whose name, archive flag, columns or cards changed since the last
    /// successful push. A board is re-queued by every mutation that touches it.
    pub fn unsynced_boards(&self) -> Result<Vec<Board>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT id, doc_id, name, archived, updated_at
                 FROM boards WHERE synced = 0 ORDER BY updated_at ASC",
            )
            .map_err(|e| format!("Could not read pending boards: {e}"))?;
        let rows = statement
            .query_map([], |row| {
                Ok(Board {
                    id: row.get(0)?,
                    doc_id: row.get(1)?,
                    name: row.get(2)?,
                    archived: row.get::<_, i64>(3)? != 0,
                    updated_at: row.get(4)?,
                })
            })
            .map_err(|e| format!("Could not read pending boards: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Could not read pending boards: {e}"))
    }

    /// The full column/card tree of one board, ready to serialise to Firestore.
    pub fn board_snapshot(&self, board_id: i64) -> Result<Vec<crate::firebase::BoardColumnSnapshot>, String> {
        let mut snapshot = Vec::new();
        for column in self.list_columns(board_id)? {
            let cards = self
                .list_board_cards(board_id)?
                .into_iter()
                .filter(|card| card.column_id == column.id)
                .map(|card| crate::firebase::BoardCardSnapshot {
                    title: card.title,
                    body: card.body,
                    position: card.position,
                })
                .collect();
            snapshot.push(crate::firebase::BoardColumnSnapshot {
                name: column.name,
                position: column.position,
                cards,
            });
        }
        Ok(snapshot)
    }

    pub fn mark_board_synced(&self, id: i64) -> Result<(), String> {
        self.conn
            .execute("UPDATE boards SET synced = 1 WHERE id = ?1", params![id])
            .map(|_| ())
            .map_err(|e| format!("Could not mark board as synced: {e}"))
    }

    /// How many boards are still waiting on the cloud. Drives the sidebar badge.
    pub fn pending_board_count(&self) -> usize {
        self.conn
            .query_row("SELECT COUNT(*) FROM boards WHERE synced = 0", [], |row| {
                row.get::<_, i64>(0)
            })
            .map(|count| count.max(0) as usize)
            .unwrap_or(0)
    }

    // ----------------------------------------------------------------- Notes
    pub fn list_notes(&self, parent_id: Option<i64>) -> Result<Vec<NoteRow>, String> {
        let (sql, row_parent): (&str, Option<i64>) = match parent_id {
            Some(id) => (
                "SELECT id, parent_id, kind, name, body, created_at, updated_at
                 FROM notes WHERE parent_id = ?1 ORDER BY kind DESC, name COLLATE NOCASE ASC",
                Some(id),
            ),
            None => (
                "SELECT id, parent_id, kind, name, body, created_at, updated_at
                 FROM notes WHERE parent_id IS NULL ORDER BY kind DESC, name COLLATE NOCASE ASC",
                None,
            ),
        };
        let mut statement = self
            .conn
            .prepare(sql)
            .map_err(|e| format!("Could not read notes: {e}"))?;
        let rows = statement
            .query_map(params![row_parent], read_note)
            .map_err(|e| format!("Could not read notes: {e}"))?;
        let mut collected = Vec::new();
        for row in rows {
            collected.push(row.map_err(|e| format!("Could not read notes: {e}"))?);
        }
        Ok(collected)
    }

    pub fn list_all_notes(&self) -> Result<Vec<NoteRow>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT id, parent_id, kind, name, body, created_at, updated_at
                 FROM notes ORDER BY parent_id, kind DESC, name COLLATE NOCASE ASC",
            )
            .map_err(|e| format!("Could not read notes: {e}"))?;
        let rows = statement
            .query_map([], read_note)
            .map_err(|e| format!("Could not read notes: {e}"))?;
        let mut collected = Vec::new();
        for row in rows {
            collected.push(row.map_err(|e| format!("Could not read notes: {e}"))?);
        }
        Ok(collected)
    }

    pub fn get_note(&self, id: i64) -> Result<Option<NoteRow>, String> {
        let row: Option<NoteRow> = self
            .conn
            .query_row(
                "SELECT id, parent_id, kind, name, body, created_at, updated_at
                 FROM notes WHERE id = ?1",
                params![id],
                read_note,
            )
            .optional()
            .map_err(|e| format!("Could not read note: {e}"))?;
        Ok(row)
    }

    pub fn create_note(
        &self,
        kind: NoteKind,
        parent_id: Option<i64>,
        name: &str,
        body: &str,
    ) -> Result<NoteRow, String> {
        let doc_id = uuid::Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "INSERT INTO notes
                     (doc_id, parent_id, name, kind, body, created_at, updated_at, synced)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, 0)",
                params![doc_id, parent_id, name, kind.as_str(), body, now],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not create note: {e}"))?;
        let id = self.conn.last_insert_rowid();
        Ok(NoteRow {
            id,
            parent_id,
            kind,
            name: name.to_string(),
            body: body.to_string(),
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn rename_note(&self, id: i64, name: &str) -> Result<(), String> {
        let updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "UPDATE notes SET name = ?1, updated_at = ?2, synced = 0 WHERE id = ?3",
                params![name, updated_at, id],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not rename note: {e}"))
    }

    pub fn save_note_body(&self, id: i64, body: &str) -> Result<(), String> {
        let updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "UPDATE notes SET body = ?1, updated_at = ?2, synced = 0 WHERE id = ?3",
                params![body, updated_at, id],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not save note: {e}"))
    }

    pub fn delete_note(&self, id: i64) -> Result<(), String> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| format!("Could not delete note: {e}"))?;
        let mut pending = vec![id];
        while let Some(target) = pending.pop() {
            tx.execute("DELETE FROM notes WHERE id = ?1", params![target])
                .map(|_| ())
                .map_err(|e| format!("Could not delete note: {e}"))?;
            let children: Vec<i64> = {
                let mut statement = tx
                    .prepare("SELECT id FROM notes WHERE parent_id = ?1")
                    .map_err(|e| format!("Could not delete note: {e}"))?;
                let rows = statement
                    .query_map(params![target], |row| row.get::<_, i64>(0))
                    .map_err(|e| format!("Could not delete note: {e}"))?;
                rows.collect::<Result<Vec<_>, _>>()
                    .map_err(|e| format!("Could not delete note: {e}"))?
            };
            pending.extend(children);
        }
        tx.commit()
            .map_err(|e| format!("Could not finalize delete: {e}"))?;
        Ok(())
    }

    // ---------------------------------------------------------- Transactions
    pub fn list_transactions(&self) -> Result<Vec<Transaction>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT id, occurred_at, kind, amount, category, note, updated_at
                 FROM transactions ORDER BY occurred_at DESC, id DESC",
            )
            .map_err(|e| format!("Could not read transactions: {e}"))?;
        let rows = statement
            .query_map([], |row| {
                Ok(Transaction {
                    id: row.get(0)?,
                    kind: TransactionKind::parse(&row.get::<_, String>(2)?),
                    amount: row.get(3)?,
                    category: row.get(4)?,
                    note: row.get(5)?,
                    occurred_at: row.get(1)?,
                    updated_at: row.get(6)?,
                })
            })
            .map_err(|e| format!("Could not read transactions: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Could not read transactions: {e}"))
    }

    pub fn create_transaction(
        &self,
        kind: TransactionKind,
        amount: f64,
        category: &str,
        note: &str,
        occurred_at: &str,
    ) -> Result<Transaction, String> {
        let doc_id = uuid::Uuid::new_v4().to_string();
        let updated_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "INSERT INTO transactions
                     (doc_id, occurred_at, kind, amount, category, note, updated_at, synced)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)",
                params![
                    doc_id,
                    occurred_at,
                    kind.as_str(),
                    amount,
                    category,
                    note,
                    updated_at
                ],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not save transaction: {e}"))?;
        let id = self.conn.last_insert_rowid();
        Ok(Transaction {
            id,
            kind,
            amount,
            category: category.to_string(),
            note: note.to_string(),
            occurred_at: occurred_at.to_string(),
            updated_at,
        })
    }

    pub fn delete_transaction(&self, id: i64) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM transactions WHERE id = ?1", params![id])
            .map(|_| ())
            .map_err(|e| format!("Could not delete transaction: {e}"))
    }

    pub fn month_summary(
        &self,
        year: i32,
        month: u32,
    ) -> Result<(f64, f64), String> {
        let first = NaiveDate::from_ymd_opt(year, month, 1)
            .ok_or_else(|| "Invalid year/month".to_string())?
            .and_hms_opt(0, 0, 0)
            .unwrap();
        let days = days_in_month(year, month);
        let last = NaiveDate::from_ymd_opt(year, month, days)
            .ok_or_else(|| "Invalid year/month".to_string())?
            .and_hms_opt(23, 59, 59)
            .unwrap();
        let start = Local
            .from_local_datetime(&first)
            .unwrap()
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Secs, true);
        let end = Local
            .from_local_datetime(&last)
            .unwrap()
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Secs, true);

        let mut statement = self
            .conn
            .prepare(
                "SELECT kind, amount FROM transactions
                 WHERE occurred_at >= ?1 AND occurred_at <= ?2",
            )
            .map_err(|e| format!("Could not read summary: {e}"))?;
        let rows = statement
            .query_map(params![start, end], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
            })
            .map_err(|e| format!("Could not read summary: {e}"))?;
        let mut income = 0.0;
        let mut expense = 0.0;
        for entry in rows {
            let (kind, amount) = entry.map_err(|e| format!("Could not read summary: {e}"))?;
            if kind == "income" {
                income += amount;
            } else {
                expense += amount;
            }
        }
        Ok((income, expense))
    }

    // ------------------------------------------------------------- Routines
    pub fn list_routines_with_today(&self) -> Result<Vec<RoutineRow>, String> {
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        let mut statement = self
            .conn
            .prepare(
                "SELECT r.id, r.name, r.created_at, r.updated_at,
                        EXISTS(SELECT 1 FROM routine_checkins c
                               WHERE c.routine_id = r.id AND c.date = ?1) AS done_today
                 FROM routines r
                 ORDER BY r.id ASC",
            )
            .map_err(|e| format!("Could not read routines: {e}"))?;
        let rows = statement
            .query_map(params![today], |row| {
                Ok(RoutineRow {
                    routine: Routine {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        created_at: row.get(2)?,
                        updated_at: row.get(3)?,
                    },
                    done_today: row.get::<_, i64>(4)? != 0,
                    streak_days: 0,
                })
            })
            .map_err(|e| format!("Could not read routines: {e}"))?;
        let mut result: Vec<RoutineRow> = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Could not read routines: {e}"))?;
        for entry in result.iter_mut() {
            entry.streak_days = self.streak_for(entry.routine.id);
        }
        Ok(result)
    }

    fn streak_for(&self, routine_id: i64) -> i64 {
        let mut count = 0;
        let today = Local::now().date_naive();
        for offset in 0..120 {
            let day = today - chrono::Duration::days(offset);
            let date = day.format("%Y-%m-%d").to_string();
            let done: Option<i64> = self
                .conn
                .query_row(
                    "SELECT 1 FROM routine_checkins WHERE routine_id = ?1 AND date = ?2",
                    params![routine_id, date],
                    |row| row.get(0),
                )
                .ok();
            if done.is_some() {
                count += 1;
            } else if offset == 0 {
                // Allow today to be empty without breaking the streak.
                continue;
            } else {
                break;
            }
        }
        count
    }

    pub fn create_routine(&self, name: &str) -> Result<Routine, String> {
        let doc_id = uuid::Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        self.conn
            .execute(
                "INSERT INTO routines (doc_id, name, created_at, updated_at, synced)
                 VALUES (?1, ?2, ?3, ?3, 0)",
                params![doc_id, name, now],
            )
            .map(|_| ())
            .map_err(|e| format!("Could not create routine: {e}"))?;
        let id = self.conn.last_insert_rowid();
        Ok(Routine {
            id,
            name: name.to_string(),
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn delete_routine(&self, id: i64) -> Result<(), String> {
        let mut statement = self
            .conn
            .prepare("DELETE FROM routine_checkins WHERE routine_id = ?1")
            .map_err(|e| format!("Could not delete routine: {e}"))?;
        statement
            .execute(params![id])
            .map(|_| ())
            .map_err(|e| format!("Could not delete routine: {e}"))?;
        self.conn
            .execute("DELETE FROM routines WHERE id = ?1", params![id])
            .map(|_| ())
            .map_err(|e| format!("Could not delete routine: {e}"))
    }

    pub fn toggle_routine_today(&self, routine_id: i64, did: bool) -> Result<(), String> {
        let date = Local::now().date_naive().format("%Y-%m-%d").to_string();
        if did {
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO routine_checkins (routine_id, date)
                     VALUES (?1, ?2)",
                    params![routine_id, date],
                )
                .map(|_| ())
                .map_err(|e| format!("Could not check in: {e}"))?;
        } else {
            self.conn
                .execute(
                    "DELETE FROM routine_checkins WHERE routine_id = ?1 AND date = ?2",
                    params![routine_id, date],
                )
                .map(|_| ())
                .map_err(|e| format!("Could not uncheck: {e}"))?;
        }
        Ok(())
    }
}

fn ensure_column(
    conn: &Connection,
    table: &str,
    column: &str,
    declaration: &str,
) -> Result<(), String> {
    let existing: Vec<String> = {
        let mut statement = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .map_err(|e| format!("Could not inspect {table}: {e}"))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|e| format!("Could not inspect {table}: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Could not inspect {table}: {e}"))?
    };

    if existing.iter().any(|name| name == column) {
        return Ok(());
    }

    conn.execute(
        &format!("ALTER TABLE {table} ADD COLUMN {column} {declaration}"),
        [],
    )
    .map(|_| ())
    .map_err(|e| format!("Could not upgrade {table}: {e}"))
}

fn renumber_column(tx: &Connection, column_id: i64) -> Result<(), String> {
    let cards: Vec<i64> = {
        let mut statement = tx
            .prepare(
                "SELECT id FROM board_cards WHERE column_id = ?1
                 ORDER BY position ASC, id ASC",
            )
            .map_err(|e| format!("Could not renumber: {e}"))?;
        let rows = statement
            .query_map(params![column_id], |row| row.get::<_, i64>(0))
            .map_err(|e| format!("Could not renumber: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Could not renumber: {e}"))?
    };
    for (index, card_id) in cards.iter().enumerate() {
        tx.execute(
            "UPDATE board_cards SET position = ?1 WHERE id = ?2",
            params![index as i64, card_id],
        )
        .map(|_| ())
        .map_err(|e| format!("Could not renumber: {e}"))?;
    }
    Ok(())
}

fn read_note(row: &rusqlite::Row<'_>) -> rusqlite::Result<NoteRow> {
    Ok(NoteRow {
        id: row.get(0)?,
        parent_id: row.get(1)?,
        kind: NoteKind::parse(&row.get::<_, String>(2)?),
        name: row.get(3)?,
        body: row.get(4)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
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
    }
}

fn seed_initial_content(conn: &Connection) -> Result<(), String> {
    // Bootstrap boards with the canonical three columns so the kanban view
    // has something to look at on a fresh install.
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM boards", [], |row| row.get(0))
        .map_err(|e| format!("Could not seed content: {e}"))?;
    if count > 0 {
        return Ok(());
    }

    let doc_id = uuid::Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    conn.execute(
        "INSERT INTO boards (doc_id, name, archived, updated_at, synced)
         VALUES (?1, ?2, 0, ?3, 0)",
        params![doc_id, "Personal", now],
    )
    .map(|_| ())
    .map_err(|e| format!("Could not seed content: {e}"))?;
    let board_id = conn.last_insert_rowid();

    let columns = ["Backlog", "In progress", "Done"];
    for (index, name) in columns.iter().enumerate() {
        conn.execute(
            "INSERT INTO board_columns (board_id, name, position, updated_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![board_id, *name, index as i64, now],
        )
        .map(|_| ())
        .map_err(|e| format!("Could not seed content: {e}"))?;
    }
    Ok(())
}

/// Parse `date` (YYYY-MM-DD) + `time` (HH:MM) entered in the UI as a local
/// datetime, returning the RFC3339 timestamp ready to store in a `TEXT`
/// column. Returns `None` if either part is blank/empty.
pub fn combine_local_date_time(
    date: &str,
    time: &str,
) -> Result<Option<String>, String> {
    let date = date.trim();
    let time = time.trim();
    if date.is_empty() && time.is_empty() {
        return Ok(None);
    }
    let date: NaiveDate = NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map_err(|e| format!("Date should look like 2024-12-01 ({e})"))?;
    let time = if time.is_empty() {
        chrono::NaiveTime::from_hms_opt(9, 0, 0).unwrap()
    } else {
        chrono::NaiveTime::parse_from_str(time, "%H:%M")
            .map_err(|e| format!("Time should look like 09:30 ({e})"))?
    };
    let naive = date
        .and_time(time)
        .and_local_timezone(Local)
        .single()
        .ok_or_else(|| "That date and time combination is ambiguous.".to_string())?;
    let utc = naive.with_timezone(&Utc);
    Ok(Some(
        utc.to_rfc3339_opts(SecondsFormat::Secs, true),
    ))
}

/// Format a stored RFC3339 timestamp as a local-day-month string for receipts.
pub fn format_local_day(iso: &str) -> String {
    DateTime::parse_from_rfc3339(iso)
        .map(|dt| dt.with_timezone(&Local).format("%a %d %b %H:%M").to_string())
        .unwrap_or_else(|_| iso.to_string())
}

/// Format a stored RFC3339 timestamp as a YYYY-MM-DD local calendar day.
pub fn format_local_calendar_day(iso: &str) -> Option<NaiveDate> {
    DateTime::parse_from_rfc3339(iso)
        .map(|dt| dt.with_timezone(&Local).date_naive())
        .ok()
}
