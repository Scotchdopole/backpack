// Everything the user can ask for from the main window. The shell handles
// these from Phase 3 on; until then only the design preview reacts.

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
  | "showDetails";
