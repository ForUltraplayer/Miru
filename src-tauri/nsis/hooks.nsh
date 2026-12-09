; @file nsis/hooks.nsh
; @brief Close Miru, then stop bundled adb.exe in $INSTDIR before install/uninstall so locked files can be replaced or removed.
;
; Note: `adb kill-server` stops the ADB server listening on the shared port 5037. When the bundled adb.exe is the
; running server, other tools (scrcpy, Android Studio, etc.) using that server lose their connection until they
; restart it. Restart Manager shutdown below targets only $INSTDIR\resources\bin\adb.exe, never adb.exe elsewhere.

!define /ifndef MIRU_ERROR_MORE_DATA 234

!macro MiruStopBundledAdb
  !define MiruAdbHookId ${__LINE__}
  IfFileExists "$INSTDIR\resources\bin\adb.exe" 0 miru_adb_done_${MiruAdbHookId}
    Push $0
    Push $1
    Push $2
    Push $3
    Push $R0

    ; Check with Windows Restart Manager whether THIS exact $INSTDIR\resources\bin\adb.exe is running.
    ; If a Restart Manager session cannot be created, do nothing (no blind kill-server).
    StrCpy $R0 ""
    !insertmacro RestartManager_StartSession $R0
    ${If} $R0 != ""
      !insertmacro RestartManager_RegisterFile $R0 "$INSTDIR\resources\bin\adb.exe"
      ${If} $0 = 0
        System::Call 'RSTRTMGR::RmGetList(p $R0, *i .r1, *i .r2, p 0, *i .r3) i .r0'
        ${If} $0 = ${MIRU_ERROR_MORE_DATA}
          ; Bundled adb.exe is actively locking files: request graceful server stop first (bounded to 5 s).
          nsExec::ExecToStack /TIMEOUT=5000 '"$INSTDIR\resources\bin\adb.exe" kill-server'
          Pop $1
          Pop $2
          Sleep 500
          ; Re-check; if a process backed by $INSTDIR\resources\bin\adb.exe is still alive, shut down only that process.
          System::Call 'RSTRTMGR::RmGetList(p $R0, *i .r1, *i .r2, p 0, *i .r3) i .r0'
          ${If} $0 = ${MIRU_ERROR_MORE_DATA}
            System::Call 'RSTRTMGR::RmShutdown(p $R0, i ${RmForceShutdown}, p 0) i .r0'
            Sleep 300
          ${EndIf}
        ${EndIf}
      ${EndIf}
      !insertmacro RestartManager_EndSession $R0
    ${EndIf}

    ClearErrors
    Pop $R0
    Pop $3
    Pop $2
    Pop $1
    Pop $0
  miru_adb_done_${MiruAdbHookId}:
  !undef MiruAdbHookId
!macroend

; Tauri inserts these hooks before its own CheckIfAppIsRunning, so close Miru first here:
; otherwise a running Miru could restart the adb server right after it was stopped.
!macro NSIS_HOOK_PREINSTALL
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  !insertmacro MiruStopBundledAdb
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  !insertmacro MiruStopBundledAdb
!macroend
