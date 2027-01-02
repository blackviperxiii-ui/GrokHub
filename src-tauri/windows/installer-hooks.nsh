; NSIS hooks for the Windows installer (bundle.windows.nsis.installerHooks).
;
; The app was "GrokHub Shell", then "Loadout", and is now "Nyx Agent". A
; Loadout install updates in place: it keeps its folder, its shortcuts
; become "Nyx Agent" ones and its old Apps entry is dropped.
;
; Installs made before the Loadout rename live in a "GrokHub Shell" folder
; with "GrokHub Shell" shortcuts. The in-app updater runs this installer with
; /UPDATE, which makes no shortcuts of its own, so without these steps the
; Start menu and the login entry keep starting the old copy.
;
; Real uninstalls (not /UPDATE) wipe app data, registry leftovers, scheduled
; tasks, pins and keychain entries. Conversations and settings live under
; %APPDATA%\NyxAgent (always removed on a real uninstall). User-content
; folders (downloaded models; projects/exports) are optional checkboxes on
; the confirm page, both ticked by default. Gate every wipe on
; $UpdateMode <> 1 so an in-app update never deletes the user's data.
;
; Silent/passive uninstall skips the confirm page: models and projects
; still wipe by default. Pass /KEEPMODELS and/or /KEEPPROJECTS to keep them.
; A keep-models or keep-projects file in %APPDATA%\NyxAgent does the same.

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

!define NYX_INTERNAL_ID "NyxAgent"
!define NYX_LEGACY_INTERNAL_ID "GrokHub"
!define NYX_BUNDLE_ID "dev.nyxagent.shell"
!define NYX_LEGACY_BUNDLE_ID "dev.grokhub.shell"
!define NYX_STARTUP_APPROVED "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"
!define NYX_TASK_AUTOMATIONS "Nyx Agent automations"
!define NYX_TASK_FLEET "Nyx Agent fleet"
; Per-user Run entries used instead of elevated schtasks ONLOGON (same names).
!define NYX_RUN_AUTOMATIONS "Nyx Agent automations"
!define NYX_RUN_FLEET "Nyx Agent fleet"
!define /ifndef WS_EX_LAYOUTRTL 0x00400000
!define /ifndef BST_CHECKED 1

; Untick one user-content box when its keep marker is in the config folder.
!macro NYX_KEEP_MARKER marker
  ${If} ${FileExists} "$APPDATA\${NYX_INTERNAL_ID}\${marker}"
  ${OrIf} ${FileExists} "$APPDATA\${NYX_LEGACY_INTERNAL_ID}\${marker}"
!macroend

; Optional user-content wipe controls (confirm page + silent defaults).
Var NyxDeleteModelsCheckbox
Var NyxDeleteModelsState
Var NyxDeleteProjectsCheckbox
Var NyxDeleteProjectsState

; Take over the uninstall confirm page. The vendored installer.nsi turns these
; into MUI_PAGE_CUSTOMFUNCTION_SHOW/LEAVE right before MUI_UNPAGE_CONFIRM.
; Defining the MUI_* names here instead would attach them to the first page
; MUI inserts (the installer's welcome page), which can't call un. functions.
!define NYX_CONFIRM_SHOW un.NyxConfirmShow
!define NYX_CONFIRM_LEAVE un.NyxConfirmLeave

; Delete known keyring accounts for one Windows Credential Manager service.
; Target names are "<account>.<service>" (windows-native-keyring-store default).
!macro NYX_CMDKEY_DELETE target
  nsExec::ExecToLog 'cmdkey /delete:"${target}"'
  Pop $R9
!macroend
!macro NYX_WIPE_KEYCHAIN_ACCOUNT service account
  !insertmacro NYX_CMDKEY_DELETE "${account}.${service}"
  !insertmacro NYX_CMDKEY_DELETE "${account}#n.${service}"
  !insertmacro NYX_CMDKEY_DELETE "${account}.0.${service}"
  !insertmacro NYX_CMDKEY_DELETE "${account}.1.${service}"
  !insertmacro NYX_CMDKEY_DELETE "${account}.2.${service}"
  !insertmacro NYX_CMDKEY_DELETE "${account}.3.${service}"
!macroend
!macro NYX_WIPE_KEYCHAIN_SERVICE service
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "shell-console-key"
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "shell-xai-oauth"
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "xai-oauth"
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "imagine-oauth"
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "hub-join-token"
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "hub-join-cert-fingerprint"
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "fleet-identity-key"
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "learned-tier-key"
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "home-assistant-token"
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "telephony-api-key"
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "telephony-webhook-secret"
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "desktop-portal-restore"
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "gw2-api-key"
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "destiny2-api-key"
  !insertmacro NYX_WIPE_KEYCHAIN_ACCOUNT "${service}" "provider-openrouter"
  !insertmacro NYX_CMDKEY_DELETE "${service}"
!macroend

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
  ${AndIf} ${FileExists} "$R0\grokhub-shell.exe"
    Delete "$R0\${MAINBINARYNAME}.exe"
    Delete "$R0\grokhub-shell.exe"
    Delete "$R0\grokhub-hub.exe"
    Delete "$R0\nyx-hub.exe"
    Delete "$R0\uninstall.exe"
    RMDir "$R0"
    ${IfNot} ${FileExists} "$R0\grokhub-shell.exe"
      DeleteRegKey SHCTX "${LOADOUT_OLD_UNINSTALL_KEY}"
      DeleteRegKey SHCTX "${LOADOUT_OLD_MANUKEY}\${LOADOUT_OLD_NAME}"
      DeleteRegKey /ifempty SHCTX "${LOADOUT_OLD_MANUKEY}"
    ${EndIf}
  ${EndIf}
!macroend

; Uninstall confirm page: stock "Delete the application data" plus two
; optional user-content boxes (models; projects/exports), both checked.
Function un.NyxConfirmShow
  ; $1 inner dialog HWND
  ; $2 window DPI
  ; $3 style
  ; $4 x
  ; $5 y
  ; $6 width
  ; $7 height
  FindWindow $1 "#32770" "" $HWNDPARENT
  System::Call "user32::GetDpiForWindow(p r1) i .r2"
  ${If} $(^RTL) = 1
    StrCpy $3 "${__NSD_CheckBox_EXSTYLE} | ${WS_EX_LAYOUTRTL}"
    IntOp $4 50 * $2
  ${Else}
    StrCpy $3 "${__NSD_CheckBox_EXSTYLE}"
    IntOp $4 0 * $2
  ${EndIf}
  IntOp $6 400 * $2
  IntOp $7 22 * $2
  IntOp $4 $4 / 96
  IntOp $6 $6 / 96
  IntOp $7 $7 / 96

  IntOp $5 90 * $2
  IntOp $5 $5 / 96
  System::Call 'user32::CreateWindowEx(i r3, w "${__NSD_CheckBox_CLASS}", w "$(deleteAppData)", i ${__NSD_CheckBox_STYLE}, i r4, i r5, i r6, i r7, p r1, i0, i0, i0) i .s'
  Pop $DeleteAppDataCheckbox

  IntOp $5 112 * $2
  IntOp $5 $5 / 96
  System::Call 'user32::CreateWindowEx(i r3, w "${__NSD_CheckBox_CLASS}", w "Also delete downloaded models", i ${__NSD_CheckBox_STYLE}, i r4, i r5, i r6, i r7, p r1, i0, i0, i0) i .s'
  Pop $NyxDeleteModelsCheckbox
  SendMessage $NyxDeleteModelsCheckbox ${BM_SETCHECK} ${BST_CHECKED} 0
  !insertmacro NYX_KEEP_MARKER "keep-models"
    SendMessage $NyxDeleteModelsCheckbox ${BM_SETCHECK} 0 0
  ${EndIf}

  IntOp $5 134 * $2
  IntOp $5 $5 / 96
  System::Call 'user32::CreateWindowEx(i r3, w "${__NSD_CheckBox_CLASS}", w "Also delete projects and exports", i ${__NSD_CheckBox_STYLE}, i r4, i r5, i r6, i r7, p r1, i0, i0, i0) i .s'
  Pop $NyxDeleteProjectsCheckbox
  SendMessage $NyxDeleteProjectsCheckbox ${BM_SETCHECK} ${BST_CHECKED} 0
  !insertmacro NYX_KEEP_MARKER "keep-projects"
    SendMessage $NyxDeleteProjectsCheckbox ${BM_SETCHECK} 0 0
  ${EndIf}

  SendMessage $HWNDPARENT ${WM_GETFONT} 0 0 $1
  SendMessage $DeleteAppDataCheckbox ${WM_SETFONT} $1 1
  SendMessage $NyxDeleteModelsCheckbox ${WM_SETFONT} $1 1
  SendMessage $NyxDeleteProjectsCheckbox ${WM_SETFONT} $1 1
FunctionEnd

Function un.NyxConfirmLeave
  SendMessage $DeleteAppDataCheckbox ${BM_GETCHECK} 0 0 $DeleteAppDataCheckboxState
  SendMessage $NyxDeleteModelsCheckbox ${BM_GETCHECK} 0 0 $NyxDeleteModelsState
  SendMessage $NyxDeleteProjectsCheckbox ${BM_GETCHECK} 0 0 $NyxDeleteProjectsState
FunctionEnd

; Resolve optional user-content wipe flags. Empty state (silent/passive page
; skipped) means wipe, unless /KEEPMODELS or /KEEPPROJECTS was passed.
; Parse $CMDLINE (same as the template's un.onInit); $InstallerArgs is not
; defined in this bundler template.
!macro NYX_RESOLVE_USER_CONTENT_FLAGS
  ${If} $NyxDeleteModelsState == ""
    StrCpy $NyxDeleteModelsState 1
    ClearErrors
    ${GetOptions} $CMDLINE "/KEEPMODELS" $R9
    ${IfNot} ${Errors}
      StrCpy $NyxDeleteModelsState 0
    ${EndIf}
    !insertmacro NYX_KEEP_MARKER "keep-models"
      StrCpy $NyxDeleteModelsState 0
    ${EndIf}
  ${EndIf}
  ${If} $NyxDeleteProjectsState == ""
    StrCpy $NyxDeleteProjectsState 1
    ClearErrors
    ${GetOptions} $CMDLINE "/KEEPPROJECTS" $R9
    ${IfNot} ${Errors}
      StrCpy $NyxDeleteProjectsState 0
    ${EndIf}
    !insertmacro NYX_KEEP_MARKER "keep-projects"
      StrCpy $NyxDeleteProjectsState 0
    ${EndIf}
  ${EndIf}
!macroend

; Before files are removed: stop services/tasks and kill leftover processes.
; Never runs when the in-app updater passed /UPDATE. Does not force the
; stock "Delete the application data" checkbox — that box is respected.
!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    nsExec::ExecToLog 'schtasks /End /TN "${NYX_TASK_AUTOMATIONS}"'
    Pop $R9
    nsExec::ExecToLog 'schtasks /Delete /TN "${NYX_TASK_AUTOMATIONS}" /F'
    Pop $R9
    nsExec::ExecToLog 'schtasks /End /TN "${NYX_TASK_FLEET}"'
    Pop $R9
    nsExec::ExecToLog 'schtasks /Delete /TN "${NYX_TASK_FLEET}" /F'
    Pop $R9

    ; Tauri's CheckIfAppIsRunning only looks at the main exe; hub and legacy
    ; binaries can still lock files under the install folder.
    nsExec::ExecToLog 'taskkill /F /IM nyx-agent.exe /T'
    Pop $R9
    nsExec::ExecToLog 'taskkill /F /IM nyx-hub.exe /T'
    Pop $R9
    nsExec::ExecToLog 'taskkill /F /IM grokhub-shell.exe /T'
    Pop $R9
    nsExec::ExecToLog 'taskkill /F /IM grokhub-hub.exe /T'
    Pop $R9
    nsExec::ExecToLog 'taskkill /F /IM Loadout.exe /T'
    Pop $R9
    nsExec::ExecToLog 'taskkill /F /IM grokhub.exe /T'
    Pop $R9
    Sleep 500

    ; Every saved credential, whatever its account, while the app still exists.
    nsExec::ExecToLog /TIMEOUT=60000 '"$INSTDIR\${MAINBINARYNAME}.exe" --wipe-keychain --version'
    Pop $R9
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    ; URL protocols only on a real uninstall (an update re-registers them).
    DeleteRegKey HKCU "Software\Classes\nyx"
    DeleteRegKey HKCU "Software\Classes\loadout"

    SetShellVarContext current
    !insertmacro NYX_RESOLVE_USER_CONTENT_FLAGS

    ; Conversations, settings, hub state, logs (and the pre-rename folders).
    RMDir /r "$APPDATA\${NYX_INTERNAL_ID}"
    RMDir /r "$APPDATA\${NYX_LEGACY_INTERNAL_ID}"
    RMDir /r "$APPDATA\${NYX_LEGACY_INTERNAL_ID}.pre-nyx-backup"
    RMDir /r "$LOCALAPPDATA\${NYX_INTERNAL_ID}"
    RMDir /r "$LOCALAPPDATA\${NYX_LEGACY_INTERNAL_ID}"

    ; WebView2 profile and window-state (current + legacy bundle ids).
    RMDir /r "$LOCALAPPDATA\${NYX_BUNDLE_ID}"
    RMDir /r "$LOCALAPPDATA\${NYX_LEGACY_BUNDLE_ID}"
    RMDir /r "$APPDATA\${NYX_BUNDLE_ID}"
    RMDir /r "$APPDATA\${NYX_LEGACY_BUNDLE_ID}"

    ; Optional: downloaded models and old recordings. Anything else in these
    ; folders, such as a source checkout, stays.
    ${If} $NyxDeleteModelsState = 1
      RMDir /r "$PROFILE\${NYX_INTERNAL_ID}\models"
      RMDir /r "$PROFILE\${NYX_INTERNAL_ID}\recordings"
      RMDir "$PROFILE\${NYX_INTERNAL_ID}"
      RMDir /r "$PROFILE\${NYX_LEGACY_INTERNAL_ID}\models"
      RMDir /r "$PROFILE\${NYX_LEGACY_INTERNAL_ID}\recordings"
      RMDir "$PROFILE\${NYX_LEGACY_INTERNAL_ID}"
    ${EndIf}

    ; Optional: projects and exports (work folders + Documents trees).
    ${If} $NyxDeleteProjectsState = 1
      RMDir /r "$PROFILE\${NYX_INTERNAL_ID}-Work"
      RMDir /r "$PROFILE\${NYX_LEGACY_INTERNAL_ID}-Work"
      RMDir /r "$DOCUMENTS\${PRODUCTNAME}"
      RMDir /r "$DOCUMENTS\${LOADOUT_PREV_NAME}"
      RMDir /r "$DOCUMENTS\${LOADOUT_OLD_NAME}"
      RMDir /r "$DOCUMENTS\GrokHub"
    ${EndIf}

    ; Start at login (current + legacy value names), fleet/automations Run
    ; entries, and StartupApproved.
    DeleteRegValue HKCU "${LOADOUT_RUN_KEY}" "${LOADOUT_RUN_NAME}"
    DeleteRegValue HKCU "${LOADOUT_RUN_KEY}" "${LOADOUT_PREV_NAME}"
    DeleteRegValue HKCU "${LOADOUT_RUN_KEY}" "${LOADOUT_OLD_NAME}"
    DeleteRegValue HKCU "${LOADOUT_RUN_KEY}" "${NYX_RUN_FLEET}"
    DeleteRegValue HKCU "${LOADOUT_RUN_KEY}" "${NYX_RUN_AUTOMATIONS}"
    DeleteRegValue HKCU "${NYX_STARTUP_APPROVED}" "${LOADOUT_RUN_NAME}"
    DeleteRegValue HKCU "${NYX_STARTUP_APPROVED}" "${LOADOUT_PREV_NAME}"
    DeleteRegValue HKCU "${NYX_STARTUP_APPROVED}" "${LOADOUT_OLD_NAME}"
    DeleteRegValue HKCU "${NYX_STARTUP_APPROVED}" "${NYX_RUN_FLEET}"
    DeleteRegValue HKCU "${NYX_STARTUP_APPROVED}" "${NYX_RUN_AUTOMATIONS}"

    ; Installer manufacturer/product keys and leftover uninstall entries.
    DeleteRegKey SHCTX "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty SHCTX "${MANUKEY}"
    DeleteRegValue HKCU "${MANUPRODUCTKEY}" "Installer Language"
    DeleteRegKey /ifempty HKCU "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty HKCU "${MANUKEY}"
    DeleteRegKey SHCTX "${LOADOUT_PREV_PRODUCTKEY}"
    DeleteRegKey /ifempty SHCTX "${LOADOUT_PREV_MANUKEY}"
    DeleteRegKey SHCTX "${LOADOUT_PREV_UNINSTALL_KEY}"
    DeleteRegKey SHCTX "${LOADOUT_OLD_PRODUCTKEY}"
    DeleteRegKey SHCTX "${LOADOUT_OLD_MANUKEY}\${LOADOUT_OLD_NAME}"
    DeleteRegKey /ifempty SHCTX "${LOADOUT_OLD_MANUKEY}"
    DeleteRegKey SHCTX "${LOADOUT_OLD_UNINSTALL_KEY}"
    DeleteRegKey HKCU "${LOADOUT_PREV_PRODUCTKEY}"
    DeleteRegKey /ifempty HKCU "${LOADOUT_PREV_MANUKEY}"
    DeleteRegKey HKCU "${LOADOUT_OLD_PRODUCTKEY}"
    DeleteRegKey /ifempty HKCU "${LOADOUT_OLD_MANUKEY}"

    ; Taskbar pins and leftover Start menu / desktop shortcuts.
    Delete "${LOADOUT_PINS}\${PRODUCTNAME}.lnk"
    Delete "${LOADOUT_PINS}\${LOADOUT_PREV_NAME}.lnk"
    Delete "${LOADOUT_PINS}\${LOADOUT_OLD_NAME}.lnk"
    Delete "$SMPROGRAMS\${PRODUCTNAME}.lnk"
    Delete "$SMPROGRAMS\${LOADOUT_PREV_NAME}.lnk"
    Delete "$SMPROGRAMS\${LOADOUT_OLD_NAME}.lnk"
    Delete "$DESKTOP\${PRODUCTNAME}.lnk"
    Delete "$DESKTOP\${LOADOUT_PREV_NAME}.lnk"
    Delete "$DESKTOP\${LOADOUT_OLD_NAME}.lnk"

    ; Program leftovers in legacy install folders (not the folder just removed).
    RMDir /r "$LOCALAPPDATA\${LOADOUT_OLD_NAME}"
    RMDir /r "$LOCALAPPDATA\${LOADOUT_PREV_NAME}"

    ; OS keychain: keyring stores targets as "<account>.<service>".
    !insertmacro NYX_WIPE_KEYCHAIN_SERVICE "NyxAgent"
    !insertmacro NYX_WIPE_KEYCHAIN_SERVICE "GrokHub"
    !insertmacro NYX_WIPE_KEYCHAIN_SERVICE "NyxAgent provider keys"
    !insertmacro NYX_WIPE_KEYCHAIN_SERVICE "GrokHub provider keys"
    ; Catch any leftover targets whose name ends with our service (chunks, peers).
    nsExec::ExecToLog 'powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "$$list=(cmdkey /list 2>$$null) -join \"`n\"; foreach($$s in @(\"NyxAgent\",\"GrokHub\",\"NyxAgent provider keys\",\"GrokHub provider keys\")){ [regex]::Matches($$list,\"Target:\s*(.+)\") | ForEach-Object { $$t=$$_.Groups[1].Value.Trim() -replace \"^.*?:target=\",\"\"; if($$t -like (\"*.\"+$$s) -or $$t -eq $$s){ cmdkey /delete:\"$$t\" 2>$$null | Out-Null } } }"'
    Pop $R9
  ${EndIf}
!macroend

