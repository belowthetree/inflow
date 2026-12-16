!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegKey HKCU "Software\Classes\*\shell\InfoWorldAdd"
    DeleteRegKey HKCU "Software\Classes\Directory\shell\InfoWorldAdd"
    DeleteRegKey HKCU "Software\Classes\Directory\Background\shell\InfoWorldAdd"
    DeleteRegKey HKCU "Software\Google\Chrome\NativeMessagingHosts\com.inflow.desktop"
    DeleteRegKey HKCU "Software\Microsoft\Edge\NativeMessagingHosts\com.inflow.desktop"
    DeleteRegKey HKCU "Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.inflow.desktop"
    DeleteRegKey HKCU "Software\Chromium\NativeMessagingHosts\com.inflow.desktop"
    DeleteRegKey HKCU "Software\Mozilla\NativeMessagingHosts\com.inflow.desktop"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "InfoWorld"
  ${EndIf}
!macroend
