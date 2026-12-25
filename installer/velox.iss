; Velox 0.10.0 — Single-File Windows Wizard Installer (Inno Setup 6)
; Installa e configura tutto in un unico wizard pulito (zero .zip, zero .bat, zero .ps1):
;   1. Arresta in modo pulito VeloxService (senza ritardi su PC nuovi e senza innescare SC_ACTION_RESTART)
;   2. Installa Velox.exe in C:\Program Files\Velox\Velox.exe
;   3. Configura automaticamente VeloxService (LocalSystem, Admin/UAC/Lock Screen/Ctrl+Alt+Del,
;      ACL blindate su Program Files\Velox e ProgramData\Velox, Firewall Windows)
;   4. Crea collegamenti Desktop (unico, senza duplicati) e Menu Start + Disinstallazione pulita
;   5. Avvia Velox automaticamente al termine (sia in modalità wizard sia in aggiornamento silenzioso)

#ifndef VeloxVersion
  #define VeloxVersion "0.14.1"
#endif

[Setup]
AppId={{9F4E2C1B-7A83-4D6E-B5F2-3C8A1D9E4B70}
AppName=Velox
AppVersion={#VeloxVersion}
AppVerName=Velox {#VeloxVersion}
AppPublisher=Cosmin Ministeri
AppPublisherURL=https://github.com/cosminministeri/velox
AppSupportURL=https://github.com/cosminministeri/velox/issues
VersionInfoVersion={#VeloxVersion}.0
VersionInfoCompany=Cosmin Ministeri
VersionInfoDescription=Velox Setup - Remote Desktop Nativo Ultra-Low Latency
VersionInfoProductName=Velox
VersionInfoProductVersion={#VeloxVersion}
DefaultDirName={autopf}\Velox
DefaultGroupName=Velox
PrivilegesRequired=admin
OutputDir=..\target\release
OutputBaseFilename=Velox-Setup
SetupIconFile=..\crates\host-windows\assets\velox.ico
UninstallDisplayIcon={app}\Velox.exe
UninstallDisplayName=Velox - Remote Desktop Nativo
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ShowLanguageDialog=no
DisableWelcomePage=no
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
DisableFinishedPage=no
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=force
CloseApplicationsFilter=Velox.exe,velox-host.exe,velox-client.exe
RestartApplications=no
AllowNoIcons=yes

[Languages]
Name: "italian"; MessagesFile: "compiler:Languages\Italian.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Messages]
italian.WelcomeLabel1=Benvenuto in Velox {#VeloxVersion}
italian.WelcomeLabel2=Questo wizard installa Velox e configura automaticamente tutto ciò che serve:%n%n• App Desktop nativa GPU Direct2D (apertura in finestra)%n• Servizio Windows Admin + UAC + Schermata di blocco + Ctrl+Alt+Del%n• Regole Windows Firewall automatiche (LAN / Tailscale / P2P)%n• Trasferimento bidirezionale file/progetti (PC <-> PC / Android) e Appunti istantanei%n%nPremi Avanti per installare o aggiornare automaticamente.
italian.FinishedHeadingLabel=Velox {#VeloxVersion} è pronto!
italian.FinishedLabel=Installazione completata con successo. Il servizio Windows Velox è già attivo in background con supporto Admin e UAC.%n%nPremi Fine per aprire subito Velox.

[Tasks]
Name: "desktopicon"; Description: "Crea collegamento sul Desktop"; GroupDescription: "Collegamenti:"

[Files]
Source: "..\target\release\Velox.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Velox"; Filename: "{app}\Velox.exe"; WorkingDir: "{app}"; Comment: "Velox - Remote Desktop Nativo Ultra-Low Latency"
Name: "{group}\Disinstalla Velox"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Velox"; Filename: "{app}\Velox.exe"; WorkingDir: "{app}"; Comment: "Velox - Remote Desktop Nativo Ultra-Low Latency"; Tasks: desktopicon

[Run]
Filename: "{app}\Velox.exe"; Parameters: "--install-service --silent --no-relaunch --no-desktop-shortcut"; StatusMsg: "Configurazione servizio Velox (Admin, UAC, Firewall)..."; Flags: runhidden waituntilterminated
Filename: "{app}\Velox.exe"; Description: "Avvia Velox adesso"; Flags: nowait postinstall skipifsilent runasoriginaluser
Filename: "{app}\Velox.exe"; Flags: nowait skipifnotsilent runasoriginaluser

[UninstallRun]
Filename: "{app}\Velox.exe"; Parameters: "--uninstall-service --silent"; RunOnceId: "UninstallVeloxService"; Flags: runhidden waituntilterminated

[Code]
procedure StopRunningVeloxBeforeInstall();
var
  ResultCode: Integer;
  QueryCode: Integer;
  Attempt: Integer;
begin
  // Richiede arresto pulito di VeloxService.
  // 1060 = ERROR_SERVICE_DOES_NOT_EXIST (PC pulito), 1062 = ERROR_SERVICE_NOT_ACTIVE (gia' fermo):
  // in entrambi i casi evitiamo qualsiasi attesa inutile.
  if Exec(ExpandConstant('{sys}\sc.exe'), 'stop VeloxService', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) then
  begin
    if (ResultCode <> 1060) and (ResultCode <> 1062) then
    begin
      // Attende fino a 7.5s (> CHILD_GRACEFUL_STOP_TIMEOUT_MS = 3s) che VeloxService arrivi a STOPPED
      // prima di chiudere eventuali dashboard residue, cosi' SCM non innesca SC_ACTION_RESTART.
      for Attempt := 1 to 25 do
      begin
        Sleep(300);
        if Exec(ExpandConstant('{sys}\cmd.exe'), '/C sc query VeloxService | findstr /I "STOPPED" >nul', '', SW_HIDE, ewWaitUntilTerminated, QueryCode) then
        begin
          if QueryCode = 0 then
            Break;
        end;
        // Esce subito anche se il servizio e' stato nel frattempo rimosso (1060).
        if Exec(ExpandConstant('{sys}\sc.exe'), 'query VeloxService', '', SW_HIDE, ewWaitUntilTerminated, QueryCode) then
        begin
          if QueryCode = 1060 then
            Break;
        end;
      end;
    end;
  end;

  // Chiude eventuali finestre Dashboard o istanze standalone residue (VeloxService e' gia' fermo).
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM Velox.exe /T', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM velox-host.exe /T', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(300);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRunningVeloxBeforeInstall();
  Result := '';
end;

// Nota disinstallazione: [UninstallRun] esegue `Velox.exe --uninstall-service --silent` PRIMA
// della rimozione file, arrestando e rimuovendo VeloxService + chiudendo le Dashboard senza
// uccidere brutalmente `--service` (che potrebbe innescare SC_ACTION_RESTART).
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  ResultCode: Integer;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM velox-host.exe /T', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  end;
end;
