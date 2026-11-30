; NSIS hooks for the Windows installer (bundle.windows.nsis.installerHooks).
;
; Installs made before the Loadout rename live in a "GrokHub Shell" folder
; with "GrokHub Shell" shortcuts. The in-app updater runs this installer with
; /UPDATE, which makes no shortcuts of its own, so without these steps the
; Start menu and the login entry keep starting the old copy. App data lives
; elsewhere and is never touched here.

!define LOADOUT_OLD_NAME "GrokHub Shell"
!define LOADOUT_RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define LOADOUT_OLD_UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${LOADOUT_OLD_NAME}"

!define LOADOUT_PINS "$APPDATA\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"

; Replace the old shortcut in `dir` with this install's, keeping where the
; user put it. A new shortcut starts in $INSTDIR, not the deleted old folder.
!macro LOADOUT_MOVE_SHORTCUT dir
  ${If} ${FileExists} "${dir}\${LOADOUT_OLD_NAME}.lnk"
    Delete "${dir}\${LOADOUT_OLD_NAME}.lnk"
    ${IfNot} ${FileExists} "${dir}\${PRODUCTNAME}.lnk"
      SetOutPath "$INSTDIR"
      CreateShortCut "${dir}\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
      !insertmacro SetLnkAppUserModelId "${dir}\${PRODUCTNAME}.lnk"
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro LOADOUT_MOVE_SHORTCUT "$SMPROGRAMS"
  !insertmacro LOADOUT_MOVE_SHORTCUT "$DESKTOP"

  ; A taskbar pin of the old exe keeps its file name, since renaming a pin
  ; unpins it, and points at the new exe with this app's id so it opens it.
  ${If} ${FileExists} "${LOADOUT_PINS}\${LOADOUT_OLD_NAME}.lnk"
    !insertmacro SetShortcutTarget "${LOADOUT_PINS}\${LOADOUT_OLD_NAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    !insertmacro SetLnkAppUserModelId "${LOADOUT_PINS}\${LOADOUT_OLD_NAME}.lnk"
  ${EndIf}

  ; Tauri stores InstallLocation in quotes; Apps & features and tools that
  ; read it expect a bare path.
  WriteRegStr SHCTX "${UNINSTKEY}" "InstallLocation" "$INSTDIR"

  ; Start at login keeps the path it was switched on from, under either name.
  ReadRegStr $R0 HKCU "${LOADOUT_RUN_KEY}" "${PRODUCTNAME}"
  ReadRegStr $R1 HKCU "${LOADOUT_RUN_KEY}" "${LOADOUT_OLD_NAME}"
  ${If} $R0 != ""
  ${OrIf} $R1 != ""
    DeleteRegValue HKCU "${LOADOUT_RUN_KEY}" "${LOADOUT_OLD_NAME}"
    WriteRegStr HKCU "${LOADOUT_RUN_KEY}" "${PRODUCTNAME}" '"$INSTDIR\${MAINBINARYNAME}.exe" --autostart'
  ${EndIf}

  ; Retire the old install: its program files, then its Apps entry once they are gone.
  ReadRegStr $R0 SHCTX "${LOADOUT_OLD_UNINSTALL_KEY}" "InstallLocation"
  StrCpy $R1 $R0 1
  ${If} $R1 == '"'
    StrCpy $R0 $R0 -1 1
  ${EndIf}
  ${If} $R0 == ""
    StrCpy $R0 "$LOCALAPPDATA\${LOADOUT_OLD_NAME}"
  ${EndIf}
  ${If} $R0 != $INSTDIR
  ${AndIf} ${FileExists} "$R0\${MAINBINARYNAME}.exe"
    Delete "$R0\${MAINBINARYNAME}.exe"
    Delete "$R0\grokhub-hub.exe"
    Delete "$R0\uninstall.exe"
    RMDir "$R0"
    ${IfNot} ${FileExists} "$R0\${MAINBINARYNAME}.exe"
      DeleteRegKey SHCTX "${LOADOUT_OLD_UNINSTALL_KEY}"
    ${EndIf}
  ${EndIf}
!macroend
