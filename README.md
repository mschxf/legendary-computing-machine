# Dayflow

A free, local-first personal productivity workspace built with Rust.

## Current status: v0.3 - Boards, notes, money, routines, and reminders

Included:
- Dark navy / blue desktop interface with sidebar navigation for Overview,
  Calendar, Tasks, Boards, Notes, Money, Routines, and Account
- SQLite-backed local storage under `%APPDATA%\Dayflow\Dayflow\dayflow.db`
- **Overview**: greeting, mode indicator, and task / sync counts
- **Calendar**: a month grid populated from scheduled tasks, with a
  per-day quick-add form (title, date, optional time, reminder)
- **Tasks**: add, complete, schedule with a due date + time and a reminder lead
  time; per-task due, reminder, and sync status
- **Boards**: kanban with boards, columns, and cards. Create, rename, and
  archive boards; rename and delete columns; create, edit (title + body),
  delete, and move cards between columns
- **Notes**: a folder tree with markdown-style bodies, inline rename, a
  contents browser for the current folder, and text export
- **Money**: manual income / expense entries by category and date
- **Routines**: recurring items with a per-day completion log
- **Account**: sign in / create an account against the `dayflow-ce53a`
  Firebase project
- **Notifications**: native Windows toasts for scheduled reminders, a default
  lead time, quiet hours, and a "send a test toast" button. A background
  worker polls every 30 seconds; reminders that fall inside quiet hours are
  deferred to the end of the window instead of being dropped
- **Cloud sync**: background push of local changes to Cloud Firestore
  - `users/{uid}/tasks/{task-doc-id}`
  - `users/{uid}/boards/{board-doc-id}` (board, columns, and cards in one
    document, so a card move is a single atomic write)
- ID tokens stored in the Windows Credential Manager (with a transparent local
  fallback if the credential store is unavailable)
- Friendly error messages for the common Firebase Auth failures
- Token auto-refresh when the cached ID token is about to expire

Planned:
- Pulling remote changes on launch and two-way conflict resolution
- Drag-and-drop for cards (currently moved with the ◀ / ▶ controls)
- A custom AppUserModelId so toasts show "Dayflow" rather than
  "Windows PowerShell" in the Action Center
- A web companion that uses the same Firestore schema

## Requirements

- Windows 10 or 11
- Rust stable toolchain
- Visual Studio C++ Build Tools (MSVC)

Install Rust from https://rustup.rs/

## Run

Open PowerShell in the project folder:

```powershell
cargo run
```

Build an optimized executable:

```powershell
cargo build --release
```

The executable will be at:

```text
target\release\dayflow.exe
```

## Local data

Dayflow stores its SQLite database in the operating system's application
data directory. On Windows, this is normally under:

```text
%APPDATA%\Dayflow\Dayflow\
```

The database is named `dayflow.db`. The main tables are `tasks`, `boards`,
`board_columns`, `board_cards`, `notes`, `transactions`, `routines`, and
`notification_prefs`, plus a small `settings` table that remembers the last
signed-in email so the field is pre-filled on the Account screen.

Every row that syncs carries a `doc_id` (its Firestore document id) and a
`synced` flag. Anything with `synced = 0` is re-pushed by the background
worker; rows flip back to `synced = 0` on every edit, so an offline change is
never lost.

If the Windows Credential Manager is unavailable, the cache file is written
next to the database as `auth-fallback.json`. Delete that file (and the
matching Credential Manager entry, if any) to fully sign out.

## Firebase setup

Your Firebase project for Dayflow is `dayflow-ce53a`. To onboard a fresh
checkout:

1. Create the Firebase project (or reuse `dayflow-ce53a`). Enable
   **Authentication -> Sign-in method -> Email/Password**.
2. Create a **Cloud Firestore** database in production mode.
3. Add a web app so the SDK can be configured. The web API key in
   `src/firebase.rs` is the *client* API key for that web app. Restrict it
   in the Google Cloud console to the Identity Toolkit and Firestore REST
   APIs only, and bind it to your domain if you ship a web companion.
4. Deploy Firestore rules that allow each signed-in user to read and write
   only their own documents. A starting rule set:

   ```text
   rules_version = '2';
   service cloud.firestore {
     match /databases/{database}/documents {
       match /users/{uid}/{collection}/{docId} {
         allow read, write: if request.auth != null
                           && request.auth.uid == uid;
       }
     }
   }
   ```

   The `{collection}` wildcard covers `tasks` and `boards`. Both are written by
   the desktop client with an explicit `updateMask`, so fields added by a
   future version of the app are preserved by an older one.

Do **not** embed a Firebase service account private key in the desktop
application. The desktop client signs the user in with their own email and
password and uses the resulting ID token for every request.

## Project principles

- Free core functionality
- No AI features
- User-owned data
- No subscription gates
- Local data first, cloud sync when configured
