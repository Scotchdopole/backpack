// Everything the user can ask for. The shell handles each one
// (`src-tauri/src/commands.rs`); in the browser the design preview reacts.

export type Action =
  | "chooseFolder"
  | "addFolder"
  | "connectGoogle"
  | "cancelConnect"
  | "enableStartAtLogin"
  | "skipStartAtLogin"
  | "continueExistingBackup"
  | "startNewBackup"
  | "pause"
  | "resume"
  | "openDriveStorage"
  | "openDriveTrash"
  | "disconnect"
  | "openLogs"
  | "openPrivacy"
  | "openSource"
  | "showDetails";

/** What the user can ask for one folder, by its id. */
export type FolderAction = "openInDrive" | "openFolder" | "stop" | "startNew";
