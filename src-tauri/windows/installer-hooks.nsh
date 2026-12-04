; NSIS hooks for the Windows installer (bundle.windows.nsis.installerHooks).
;
; The app was "GrokHub Shell", then "Loadout", and is now "Nyx Agent". A
; Loadout install updates in place: it keeps its folder, its shortcuts
; become "Nyx Agent" ones and its old Apps entry is dropped.
;
; Installs made before the Loadout rename live in a "GrokHub Shell" folder
; with "GrokHub Shell" shortcuts. The in-app updater runs this installer with
; /UPDATE, which makes no shortcuts of its own, so without these steps the
; Start menu and the login entry keep starting the old copy. App data lives
; elsewhere and is never touched here.

!define LOADOUT_OLD_NAME "GrokHub Shell"
!define LOADOUT_RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define LOADOUT_OLD_UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${LOADOUT_OLD_NAME}"

; The Loadout-era install (publisher and product both "Loadout").
!define LOADOUT_PREV_NAME "Loadout"
!define LOADOUT_PREV_PRODUCTKEY "Software\Loadout\Loadout"
!define LOADOUT_PREV_MANUKEY "Software\Loadout"
!define LOADOUT_PREV_UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${LOADOUT_PREV_NAME}"
; Start at login keeps this value name (nyx_core::brand::AUTOSTART_NAME).
!define LOADOUT_RUN_NAME "Nyx Agent"

; Before the publisher was set to Loadout, Tauri took it from the bundle
; identifier, so installs remember their folder under this key.
!define LOADOUT_OLD_MANUKEY "Software\grokhub"
!define LOADOUT_OLD_PRODUCTKEY "${LOADOUT_OLD_MANUKEY}\Loadout"

!define LOADOUT_PINS "$APPDATA\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"

; Replace the old shortcut in `dir` with this install's, keeping where the
; user put it. A new shortcut starts in $INSTDIR, not the deleted old folder.
!macro LOADOUT_MOVE_SHORTCUT dir old
  ${If} ${FileExists} "${dir}\${old}.lnk"
    Delete "${dir}\${old}.lnk"
    ${IfNot} ${FileExists} "${dir}\${PRODUCTNAME}.lnk"
      SetOutPath "$INSTDIR"
      CreateShortCut "${dir}\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
      !insertmacro SetLnkAppUserModelId "${dir}\${PRODUCTNAME}.lnk"
    ${EndIf}
  ${EndIf}
!macroend

; An update runs passively and reads the install folder from the new
; publisher's key, which a pre-rename install never wrote, so it would install
; a second copy in the default folder. Keep the folder the old key names.
!macro NSIS_HOOK_PREINSTALL
  StrCpy $R2 0
  ${If} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
    StrCpy $R2 1
  ${EndIf}
  ReadRegStr $R0 SHCTX "${MANUPRODUCTKEY}" ""
  ReadRegStr $R1 SHCTX "${LOADOUT_PREV_PRODUCTKEY}" ""
  ${If} $R1 == ""
    ReadRegStr $R1 SHCTX "${LOADOUT_OLD_PRODUCTKEY}" ""
  ${EndIf}
  ${If} $R2 = 1
  ${AndIf} $CmdLineInstallDir == ""
  ${AndIf} $R0 == ""
  ${AndIf} $R1 != ""
  ${If} ${FileExists} "$R1\${MAINBINARYNAME}.exe"
  ${OrIf} ${FileExists} "$R1\grokhub-shell.exe"
  ${OrIf} ${FileExists} "$R1\Loadout.exe"
    StrCpy $INSTDIR $R1
    SetOutPath $INSTDIR
  ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro LOADOUT_MOVE_SHORTCUT "$SMPROGRAMS" "${LOADOUT_OLD_NAME}"
  !insertmacro LOADOUT_MOVE_SHORTCUT "$DESKTOP" "${LOADOUT_OLD_NAME}"
  !insertmacro LOADOUT_MOVE_SHORTCUT "$SMPROGRAMS" "${LOADOUT_PREV_NAME}"
  !insertmacro LOADOUT_MOVE_SHORTCUT "$DESKTOP" "${LOADOUT_PREV_NAME}"

  ; A taskbar pin of the old exe keeps its file name, since renaming a pin
  ; unpins it, and points at the new exe with this app's id so it opens it.
  ${If} ${FileExists} "${LOADOUT_PINS}\${LOADOUT_OLD_NAME}.lnk"
    !insertmacro SetShortcutTarget "${LOADOUT_PINS}\${LOADOUT_OLD_NAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    !insertmacro SetLnkAppUserModelId "${LOADOUT_PINS}\${LOADOUT_OLD_NAME}.lnk"
  ${EndIf}
  ${If} ${FileExists} "${LOADOUT_PINS}\${LOADOUT_PREV_NAME}.lnk"
    !insertmacro SetShortcutTarget "${LOADOUT_PINS}\${LOADOUT_PREV_NAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    !insertmacro SetLnkAppUserModelId "${LOADOUT_PINS}\${LOADOUT_PREV_NAME}.lnk"
  ${EndIf}

  ; Register nyx:// and legacy loadout:// URL protocol handlers for the current user.
  WriteRegStr HKCU "Software\Classes\nyx" "" "URL:Nyx Agent Protocol"
  WriteRegStr HKCU "Software\Classes\nyx" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\nyx\DefaultIcon" "" '"$INSTDIR\${MAINBINARYNAME}.exe",0'
  WriteRegStr HKCU "Software\Classes\nyx\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
  WriteRegStr HKCU "Software\Classes\loadout" "" "URL:Nyx Agent Protocol"
  WriteRegStr HKCU "Software\Classes\loadout" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\loadout\DefaultIcon" "" '"$INSTDIR\${MAINBINARYNAME}.exe",0'
  WriteRegStr HKCU "Software\Classes\loadout\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'

  ; Remove pre-rename executables if upgrading in place inside the same folder.
  Delete "$INSTDIR\grokhub-shell.exe"
  Delete "$INSTDIR\grokhub-hub.exe"
  Delete "$INSTDIR\Loadout.exe"

  ; Tauri stores InstallLocation in quotes; Apps & features and tools that
  ; read it expect a bare path.
  WriteRegStr SHCTX "${UNINSTKEY}" "InstallLocation" "$INSTDIR"

  ; This install is now listed once, as Nyx Agent: the Loadout entry named
  ; the same folder (kept in PREINSTALL), so only its registry keys go.
  ReadRegStr $R0 SHCTX "${LOADOUT_PREV_UNINSTALL_KEY}" "InstallLocation"
  StrCpy $R1 $R0 1
  ${If} $R1 == '"'
    StrCpy $R0 $R0 -1 1
  ${EndIf}
  ${If} $R0 == $INSTDIR
  ${OrIf} $R0 == ""
    DeleteRegKey SHCTX "${LOADOUT_PREV_UNINSTALL_KEY}"
  ${EndIf}
  DeleteRegKey SHCTX "${LOADOUT_PREV_PRODUCTKEY}"
  DeleteRegKey /ifempty SHCTX "${LOADOUT_PREV_MANUKEY}"

  ; The install folder is now remembered under the Nyx Agent key.
  DeleteRegKey SHCTX "${LOADOUT_OLD_PRODUCTKEY}"
  DeleteRegKey /ifempty SHCTX "${LOADOUT_OLD_MANUKEY}"
  DeleteRegValue HKCU "${LOADOUT_OLD_PRODUCTKEY}" "Installer Language"
  DeleteRegKey /ifempty HKCU "${LOADOUT_OLD_PRODUCTKEY}"
  DeleteRegKey /ifempty HKCU "${LOADOUT_OLD_MANUKEY}"

  ; Start at login keeps the path it was switched on from, migrating legacy Run keys.
  ReadRegStr $R0 HKCU "${LOADOUT_RUN_KEY}" "${LOADOUT_RUN_NAME}"
  ReadRegStr $R1 HKCU "${LOADOUT_RUN_KEY}" "${LOADOUT_OLD_NAME}"
  ReadRegStr $R2 HKCU "${LOADOUT_RUN_KEY}" "${LOADOUT_PREV_NAME}"
  ${If} $R0 != ""
  ${OrIf} $R1 != ""
  ${OrIf} $R2 != ""
    DeleteRegValue HKCU "${LOADOUT_RUN_KEY}" "${LOADOUT_OLD_NAME}"
    DeleteRegValue HKCU "${LOADOUT_RUN_KEY}" "${LOADOUT_PREV_NAME}"
    WriteRegStr HKCU "${LOADOUT_RUN_KEY}" "${LOADOUT_RUN_NAME}" '"$INSTDIR\${MAINBINARYNAME}.exe" --autostart'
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
    Delete "$R0\grokhub-shell.exe"
    Delete "$R0\grokhub-hub.exe"
    Delete "$R0\nyx-hub.exe"
    Delete "$R0\uninstall.exe"
    RMDir "$R0"
    ${IfNot} ${FileExists} "$R0\${MAINBINARYNAME}.exe"
      DeleteRegKey SHCTX "${LOADOUT_OLD_UNINSTALL_KEY}"
      DeleteRegKey SHCTX "${LOADOUT_OLD_MANUKEY}\${LOADOUT_OLD_NAME}"
      DeleteRegKey /ifempty SHCTX "${LOADOUT_OLD_MANUKEY}"
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegKey HKCU "Software\Classes\nyx"
  DeleteRegKey HKCU "Software\Classes\loadout"
!macroend
