; Velox 0.25.0 — Single-File Windows Wizard Installer (Inno Setup 6)
; Installa e configura tutto in un unico wizard pulito (zero .zip, zero .bat, zero .ps1):
;   1. Arresta in modo pulito VeloxService (senza ritardi su PC nuovi e senza innescare SC_ACTION_RESTART)
;   2. Installa Velox.exe in C:\Program Files\Velox\Velox.exe
;   3. Configura automaticamente VeloxService (LocalSystem, Admin/UAC/Lock Screen/Ctrl+Alt+Del,
;      ACL blindate su Program Files\Velox e ProgramData\Velox, Firewall Windows)
;   4. Crea collegamenti Desktop (unico, senza duplicati) e Menu Start + Disinstallazione pulita
;   5. Avvia Velox automaticamente al termine (sia in modalità wizard sia in aggiornamento silenzioso)

#ifndef VeloxVersion
  #define VeloxVersion "0.25.0"
#endif

[Setup]
AppId={{9F4E2C1B-7A83-4D6E-B5F2-3C8A1D9E4B70}
AppName=Velox
AppVersion={#VeloxVersion}
AppVerName=Velox {#VeloxVersion}
AppPublisher=Velox
AppPublisherURL=https://github.com/cosminministeri/velox
AppSupportURL=https://github.com/cosminministeri/velox/issues
VersionInfoVersion={#VeloxVersion}.0
VersionInfoCompany=Velox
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
ShowLanguageDialog=yes
LanguageDetectionMethod=uilanguage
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
english.WelcomeLabel1=Welcome to Velox {#VeloxVersion}
english.WelcomeLabel2=This wizard installs Velox and automatically configures everything you need:%n%n• Native GPU Direct2D Desktop App (windowed launch)%n• Windows Service with Admin + UAC + Lock Screen + Ctrl+Alt+Del support%n• Automatic Windows Firewall rules (LAN / Tailscale / P2P)%n• Bidirectional file/project transfer (PC <-> PC / Android) and instant Clipboard%n%nClick Next to install or update automatically.
english.FinishedHeadingLabel=Velox {#VeloxVersion} is ready!
english.FinishedLabel=Installation completed successfully. The Velox Windows Service is already running in the background with Admin and UAC support.%n%nClick Finish to launch Velox now.

[CustomMessages]
italian.CreateDesktopIcon=Crea collegamento sul Desktop
english.CreateDesktopIcon=Create a Desktop shortcut
italian.ShortcutsGroup=Collegamenti:
english.ShortcutsGroup=Shortcuts:
italian.AppComment=Velox - Remote Desktop Nativo Ultra-Low Latency
english.AppComment=Velox - Native Ultra-Low-Latency Remote Desktop
italian.UninstallVelox=Disinstalla Velox
english.UninstallVelox=Uninstall Velox
italian.ConfigureServiceStatus=Configurazione servizio Velox (Admin, UAC, Firewall)...
english.ConfigureServiceStatus=Configuring Velox service (Admin, UAC, Firewall)...
italian.LaunchVeloxNow=Avvia Velox adesso
english.LaunchVeloxNow=Launch Velox now
italian.UsernamePageTitle=Scegli il tuo Username Velox
english.UsernamePageTitle=Choose your Velox Username
italian.UsernamePageDesc=I tuoi amici ti aggiungeranno semplicemente con Username#12345 (come su Parsec).
english.UsernamePageDesc=Your friends will add you simply with Username#12345 (just like Parsec).
italian.UsernamePageSubCaption=Scegli il nome visibile ai tuoi amici (3–24 caratteri: lettere, numeri, _ o -). Il codice univoco a 5 cifre (#XXXXX) verrà generato automaticamente e non si ripeterà mai.
english.UsernamePageSubCaption=Choose the name visible to your friends (3–24 characters: letters, numbers, _ or -). Your unique 5-digit code (#XXXXX) will be generated automatically and will never repeat.
italian.UsernameFieldLabel=Il tuo Username:
english.UsernameFieldLabel=Your Username:
italian.InvalidUsernameMsg=Username non valido.%n%nInserisci da 3 a 24 caratteri: deve iniziare con una lettera o un numero e può contenere solo lettere (A-Z, a-z), numeri (0-9), _ o -.
english.InvalidUsernameMsg=Invalid username.%n%nEnter 3 to 24 characters: it must start with a letter or number and can only contain letters (A-Z, a-z), numbers (0-9), _ or -.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:ShortcutsGroup}"

[Files]
Source: "..\target\release\Velox.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Velox"; Filename: "{app}\Velox.exe"; WorkingDir: "{app}"; Comment: "{cm:AppComment}"
Name: "{group}\{cm:UninstallVelox}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Velox"; Filename: "{app}\Velox.exe"; WorkingDir: "{app}"; Comment: "{cm:AppComment}"; Tasks: desktopicon

[Run]
Filename: "{app}\Velox.exe"; Parameters: "--install-service --silent --no-relaunch --no-desktop-shortcut {code:GetVeloxUsernameArg} {code:GetVeloxLanguageArg}"; StatusMsg: "{cm:ConfigureServiceStatus}"; Flags: runhidden waituntilterminated
Filename: "{app}\Velox.exe"; Description: "{cm:LaunchVeloxNow}"; Flags: nowait postinstall skipifsilent runasoriginaluser
Filename: "{app}\Velox.exe"; Flags: nowait skipifnotsilent runasoriginaluser

[UninstallRun]
Filename: "{app}\Velox.exe"; Parameters: "--uninstall-service --silent"; RunOnceId: "UninstallVeloxService"; Flags: runhidden waituntilterminated

[Code]
var
  UsernamePage: TInputQueryWizardPage;

function IsAsciiAlnum(Ch: Char): Boolean;
begin
  Result := ((Ch >= 'A') and (Ch <= 'Z')) or
            ((Ch >= 'a') and (Ch <= 'z')) or
            ((Ch >= '0') and (Ch <= '9'));
end;

function IsAllowedUsernameChar(Ch: Char): Boolean;
begin
  Result := IsAsciiAlnum(Ch) or (Ch = '_') or (Ch = '-');
end;

function SanitizeVeloxUsername(const Raw: String): String;
var
  Trimmed: String;
  Cleaned: String;
  I: Integer;
  Ch: Char;
begin
  Trimmed := Trim(Raw);
  Cleaned := '';
  for I := 1 to Length(Trimmed) do
  begin
    Ch := Trimmed[I];
    if IsAllowedUsernameChar(Ch) then
      Cleaned := Cleaned + Ch;
  end;
  while (Length(Cleaned) > 0) and (not IsAsciiAlnum(Cleaned[1])) do
    Delete(Cleaned, 1, 1);
  if Length(Cleaned) > 24 then
    Cleaned := Copy(Cleaned, 1, 24);
  if Length(Cleaned) < 3 then
    Result := 'VeloxUser'
  else
    Result := Cleaned;
end;

function ValidateVeloxUsername(const Raw: String): Boolean;
var
  S: String;
  I: Integer;
begin
  S := Trim(Raw);
  if (Length(S) < 3) or (Length(S) > 24) then
  begin
    Result := False;
    Exit;
  end;
  if not IsAsciiAlnum(S[1]) then
  begin
    Result := False;
    Exit;
  end;
  for I := 1 to Length(S) do
  begin
    if not IsAllowedUsernameChar(S[I]) then
    begin
      Result := False;
      Exit;
    end;
  end;
  Result := True;
end;

function ReadExistingVeloxUsername(): String;
var
  SettingsPath: String;
  Content: AnsiString;
  TextContent: String;
  KeyPos: Integer;
  StartQuote: Integer;
  EndQuote: Integer;
  Candidate: String;
begin
  Result := '';
  SettingsPath := ExpandConstant('{commonappdata}\Velox\settings.json');
  if not FileExists(SettingsPath) then
    Exit;
  if not LoadStringFromFile(SettingsPath, Content) then
    Exit;
  TextContent := String(Content);
  KeyPos := Pos('"user_name"', TextContent);
  if KeyPos = 0 then
    Exit;
  Delete(TextContent, 1, KeyPos + Length('"user_name"') - 1);
  KeyPos := Pos(':', TextContent);
  if KeyPos = 0 then
    Exit;
  Delete(TextContent, 1, KeyPos);
  TextContent := Trim(TextContent);
  if (Length(TextContent) = 0) or (TextContent[1] <> '"') then
    Exit;
  StartQuote := 1;
  Delete(TextContent, 1, StartQuote);
  EndQuote := Pos('"', TextContent);
  if EndQuote <= 1 then
    Exit;
  Candidate := Copy(TextContent, 1, EndQuote - 1);
  if ValidateVeloxUsername(Candidate) then
    Result := Candidate;
end;

procedure InitializeWizard();
var
  DefaultUser: String;
begin
  UsernamePage := CreateInputQueryPage(
    wpWelcome,
    CustomMessage('UsernamePageTitle'),
    CustomMessage('UsernamePageDesc'),
    CustomMessage('UsernamePageSubCaption')
  );
  UsernamePage.Add(CustomMessage('UsernameFieldLabel'), False);
  DefaultUser := ReadExistingVeloxUsername();
  if DefaultUser = '' then
    DefaultUser := SanitizeVeloxUsername(GetUserNameString());
  UsernamePage.Values[0] := DefaultUser;
end;

function NextButtonClick(CurPageID: Integer): Boolean;
begin
  Result := True;
  if (UsernamePage <> nil) and (CurPageID = UsernamePage.ID) then
  begin
    if not ValidateVeloxUsername(UsernamePage.Values[0]) then
    begin
      MsgBox(
        CustomMessage('InvalidUsernameMsg'),
        mbError,
        MB_OK
      );
      Result := False;
    end;
  end;
end;

function GetVeloxUsernameArg(Param: String): String;
var
  CleanName: String;
begin
  // Su aggiornamenti silenziosi (/VERYSILENT o /SILENT) preserviamo al 100% username e #XXXXX esistenti.
  if WizardSilent() or (UsernamePage = nil) then
  begin
    Result := '';
    Exit;
  end;
  CleanName := Trim(UsernamePage.Values[0]);
  if ValidateVeloxUsername(CleanName) then
    Result := '--username "' + CleanName + '"'
  else
    Result := '';
end;

function GetVeloxLanguageArg(Param: String): String;
begin
  // Su aggiornamenti silenziosi (/VERYSILENT o /SILENT) preserviamo la lingua gia' scelta in settings.json.
  if WizardSilent() then
  begin
    Result := '';
    Exit;
  end;
  if ActiveLanguage() = 'english' then
    Result := '--language en'
  else
    Result := '--language it';
end;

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
