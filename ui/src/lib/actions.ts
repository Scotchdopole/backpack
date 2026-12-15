// Everything the user can ask for. The shell handles each one
// (`src-tauri/src/commands.rs`); in the browser the design preview reacts.

export type Action =
  | "chooseFolder"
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
  | "openInDrive"
  | "disconnect"
  | "openLogs"
  | "showDetails";
