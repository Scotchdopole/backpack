; Uninstalling also removes the "start when you sign in" entry, if it was turned on.
; The backup in Google Drive and Backpack's data folder are left as they are.
!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Backpack"
!macroend
