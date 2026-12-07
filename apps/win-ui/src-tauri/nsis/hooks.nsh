!macro NSIS_HOOK_POSTINSTALL
  nsExec::ExecToLog 'sc.exe stop NexusBridgeService'
  nsExec::ExecToLog 'sc.exe delete NexusBridgeService'
  Sleep 1000
  nsExec::ExecToLog 'sc.exe create NexusBridgeService binPath= "\"$INSTDIR\nexus-win-service.exe\"" start= auto obj= "LocalSystem" DisplayName= "NexusBridge Remote Service"'
  nsExec::ExecToLog 'sc.exe description NexusBridgeService "NexusBridge zero-LAN remote control service (pre-login, Winlogon, UAC, SAS)"'
  nsExec::ExecToLog 'sc.exe failure NexusBridgeService reset= 86400 actions= restart/3000/restart/3000/restart/5000'
  WriteRegDWORD HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System" "SoftwareSASGeneration" 3
  nsExec::ExecToLog 'netsh advfirewall firewall delete rule name="NexusBridge Service"'
  nsExec::ExecToLog 'netsh advfirewall firewall delete rule name="NexusBridge UI"'
  nsExec::ExecToLog 'netsh advfirewall firewall add rule name="NexusBridge Service" dir=in action=allow program="$INSTDIR\nexus-win-service.exe" enable=yes'
  nsExec::ExecToLog 'netsh advfirewall firewall add rule name="NexusBridge Service" dir=out action=allow program="$INSTDIR\nexus-win-service.exe" enable=yes'
  nsExec::ExecToLog 'netsh advfirewall firewall add rule name="NexusBridge UI" dir=in action=allow program="$INSTDIR\nexus-win-ui.exe" enable=yes'
  nsExec::ExecToLog 'netsh advfirewall firewall add rule name="NexusBridge UI" dir=out action=allow program="$INSTDIR\nexus-win-ui.exe" enable=yes'
  nsExec::ExecToLog 'sc.exe start NexusBridgeService'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::ExecToLog 'sc.exe stop NexusBridgeService'
  nsExec::ExecToLog 'taskkill /F /IM nexus-win-worker.exe /T'
  nsExec::ExecToLog 'taskkill /F /IM nexus-win-service.exe /T'
  Sleep 1000
  nsExec::ExecToLog 'sc.exe delete NexusBridgeService'
  nsExec::ExecToLog 'netsh advfirewall firewall delete rule name="NexusBridge Service"'
  nsExec::ExecToLog 'netsh advfirewall firewall delete rule name="NexusBridge UI"'
!macroend
