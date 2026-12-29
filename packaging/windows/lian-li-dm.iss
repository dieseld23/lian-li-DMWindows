; Setup program for Lian Li DM. Build it with build-installer.ps1, which
; stages the files and passes AppVersion, AppNumericVersion and Stage.

#ifndef AppVersion
  #error AppVersion is not defined. Build through build-installer.ps1.
#endif
#ifndef AppNumericVersion
  #error AppNumericVersion is not defined. Build through build-installer.ps1.
#endif
#ifndef Stage
  #error Stage is not defined. Build through build-installer.ps1.
#endif

#define AppName "Lian Li DM"
#define ServiceName "LianLIDMDaemon"
#define ProjectUrl "https://github.com/dieseld23/lian-li-DMWindows"
#define PawnIoUrl "https://pawnio.eu"
#define WebView2Url "https://developer.microsoft.com/microsoft-edge/webview2/"
#define WebView2Client "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
#define SettingsKey "Software\Lian Li DM"

[Setup]
AppId={{6C4E4F7B-6B0F-4E1D-9C32-5E2B1A7D94C1}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppName}
AppPublisherURL={#ProjectUrl}
AppSupportURL={#ProjectUrl}/issues
VersionInfoVersion={#AppNumericVersion}
; The service runs as SYSTEM from this folder, so it stays where only administrators can write.
DefaultDirName={autopf}\{#AppName}
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.19041
WizardStyle=modern dynamic
WizardSmallImageFile={#Stage}\art\small.png
WizardImageFile={#Stage}\art\large.png
SetupIconFile={#Stage}\art\icon.ico
UninstallDisplayIcon={app}\lianli-gui.exe
UninstallDisplayName={#AppName}
Compression=lzma2/max
SolidCompression=yes
LZMAUseSeparateProcess=yes
CloseApplications=force
RestartApplications=no
SetupLogging=yes
ShowLanguageDialog=auto
OutputBaseFilename=LianLiDM-Setup-{#AppVersion}

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"

[CustomMessages]
en.LConnectManual=Set L-Connect to start manually (it cannot run at the same time as {#AppName})
es.LConnectManual=Configurar L-Connect para que se inicie manualmente (no puede ejecutarse al mismo tiempo que {#AppName})
en.OpenPawnIo=Open the PawnIO download page (needed for CPU temperature readings)
es.OpenPawnIo=Abrir la página de descarga de PawnIO (necesario para leer la temperatura de la CPU)
en.WebView2Missing=The Microsoft Edge WebView2 Runtime was not found. The {#AppName} window needs it, and you can get it from:%n%n{#WebView2Url}%n%nContinue with the installation anyway?
es.WebView2Missing=No se encontró Microsoft Edge WebView2 Runtime. La ventana de {#AppName} lo necesita, y puedes obtenerlo en:%n%n{#WebView2Url}%n%n¿Continuar con la instalación de todos modos?
en.StopFailed=Setup could not stop the {#AppName} service.%n%n%1
es.StopFailed=El instalador no pudo detener el servicio de {#AppName}.%n%n%1
en.RegisterFailed=The files were installed, but the {#AppName} service could not be started.%n%n%1
es.RegisterFailed=Los archivos se instalaron, pero no se pudo iniciar el servicio de {#AppName}.%n%n%1
en.LConnectRunning=L-Connect is running. {#AppName} will control your devices after you close L-Connect or restart Windows.
es.LConnectRunning=L-Connect se está ejecutando. {#AppName} controlará tus dispositivos cuando cierres L-Connect o reinicies Windows.
en.RemoveSettings=Do you also want to remove your {#AppName} settings and logs?
es.RemoveSettings=¿También quieres eliminar la configuración y los registros de {#AppName}?
en.RemoveServiceFailed=The {#AppName} service could not be removed.%n%n%1
es.RemoveServiceFailed=No se pudo eliminar el servicio de {#AppName}.%n%n%1

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked
Name: "lconnectmanual"; Description: "{cm:LConnectManual}"; Check: LConnectStartsWithWindows

[Files]
Source: "{#Stage}\app\*"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "{#Stage}\scripts\install-service.ps1"; DestDir: "{app}\scripts"; Flags: ignoreversion
Source: "{#Stage}\scripts\uninstall-service.ps1"; DestDir: "{app}\scripts"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\lianli-gui.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\lianli-gui.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Registry]
; Remembers that Setup changed L-Connect, so uninstalling puts it back.
Root: HKLM; Subkey: "{#SettingsKey}"; ValueType: dword; ValueName: "VendorServicesManual"; ValueData: 1; Tasks: lconnectmanual; Flags: uninsdeletekey

[Run]
Filename: "{app}\lianli-gui.exe"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent runasoriginaluser
Filename: "{#PawnIoUrl}"; Description: "{cm:OpenPawnIo}"; Flags: nowait postinstall skipifsilent shellexec runasoriginaluser; Check: not PawnIoInstalled

[Code]
const
  ServicesKey = 'SYSTEM\CurrentControlSet\Services\';
  { Above the codes Setup itself returns. }
  ServiceNotStartedExitCode = 20;

var
  ServiceNotStarted: Boolean;

function ServiceRegistered(const Name: String): Boolean;
begin
  Result := RegKeyExists(HKLM, ServicesKey + Name);
end;

function ServiceStartsWithWindows(const Name: String): Boolean;
var
  Start: Cardinal;
begin
  Result := RegQueryDWordValue(HKLM, ServicesKey + Name, 'Start', Start) and (Start = 2);
end;

function LConnectStartsWithWindows: Boolean;
begin
  Result := ServiceStartsWithWindows('LConnectService') or ServiceStartsWithWindows('LConnectServiceWatcher');
end;

function PawnIoInstalled: Boolean;
begin
  Result := ServiceRegistered('PawnIO');
end;

{ The registry can name a version that is no longer on disk, which the app cannot load. }
function WebView2Usable(const Version, Folder: String): Boolean;
begin
  Result := (Version <> '') and (Version <> '0.0.0.0') and DirExists(ExpandConstant(Folder) + '\' + Version);
end;

function WebView2Installed: Boolean;
var
  Version: String;
begin
  Result :=
    (RegQueryStringValue(HKLM32, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{#WebView2Client}', 'pv', Version)
      and WebView2Usable(Version, '{commonpf32}\Microsoft\EdgeWebView\Application'))
    or (RegQueryStringValue(HKCU, 'Software\Microsoft\EdgeUpdate\Clients\{#WebView2Client}', 'pv', Version)
      and WebView2Usable(Version, '{localappdata}\Microsoft\EdgeWebView\Application'));
end;

function ServiceRunning(const Name: String): Boolean;
var
  Code: Integer;
  Output: TExecOutput;
  Line: Integer;
begin
  Result := False;
  if not ExecAndCaptureOutput(ExpandConstant('{sys}\sc.exe'), 'query "' + Name + '"', '',
    SW_HIDE, ewWaitUntilTerminated, Code, Output) then
    Exit;
  for Line := 0 to GetArrayLength(Output.StdOut) - 1 do
    if Pos('RUNNING', Output.StdOut[Line]) > 0 then
      Result := True;
end;

{ Runs one of the service scripts. Failure holds the script's own reason when it gave one. }
function RunServiceScript(const Script, Arguments: String; var Failure: String): Boolean;
var
  Code: Integer;
  Output: TExecOutput;
  Line: Integer;
begin
  Failure := '';
  Result := ExecAndCaptureOutput(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "' + Script + '" ' + Arguments,
    '', SW_HIDE, ewWaitUntilTerminated, Code, Output) and (Code = 0);
  for Line := 0 to GetArrayLength(Output.StdOut) - 1 do
  begin
    Log('service script: ' + Output.StdOut[Line]);
    if Pos('FAILED: ', Output.StdOut[Line]) = 1 then
      Failure := Copy(Output.StdOut[Line], 9, MaxInt);
  end;
  for Line := 0 to GetArrayLength(Output.StdErr) - 1 do
  begin
    Log('service script error: ' + Output.StdErr[Line]);
    if (Failure = '') and (Trim(Output.StdErr[Line]) <> '') then
      Failure := Trim(Output.StdErr[Line]);
  end;
  if not Result and (Failure = '') then
    Failure := SysErrorMessage(Code);
end;

function InitializeSetup: Boolean;
begin
  Result := True;
  if WebView2Installed then
    Exit;
  Log('WebView2 Runtime not found');
  if not WizardSilent then
    Result := MsgBox(CustomMessage('WebView2Missing'), mbConfirmation, MB_YESNO) = IDYES;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Failure: String;
begin
  Result := '';
  if not ServiceRegistered('{#ServiceName}') then
    Exit;
  ExtractTemporaryFile('install-service.ps1');
  if not RunServiceScript(ExpandConstant('{tmp}\install-service.ps1'), '-StopOnly', Failure) then
    Result := FmtMessage(CustomMessage('StopFailed'), [Failure]);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Arguments, Failure: String;
begin
  if CurStep <> ssPostInstall then
    Exit;
  Arguments := '-RegisterOnly';
  if WizardIsTaskSelected('lconnectmanual') then
    Arguments := Arguments + ' -VendorServicesManual';
  if not RunServiceScript(ExpandConstant('{app}\scripts\install-service.ps1'), Arguments, Failure) then
  begin
    ServiceNotStarted := True;
    SuppressibleMsgBox(FmtMessage(CustomMessage('RegisterFailed'), [Failure]), mbError, MB_OK, IDOK);
  end;
end;

{ A silent install shows no message, so its exit code has to say that nothing controls the devices. }
function GetCustomSetupExitCode: Integer;
begin
  Result := 0;
  if ServiceNotStarted then
    Result := ServiceNotStartedExitCode;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID = wpFinished) and (ServiceRunning('LConnectService') or ServiceRunning('LConnectServiceWatcher')) then
    WizardForm.FinishedLabel.Caption :=
      WizardForm.FinishedLabel.Caption + #13#10#13#10 + CustomMessage('LConnectRunning');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Arguments, Failure: String;
  Code: Integer;
begin
  if CurUninstallStep <> usUninstall then
    Exit;
  Arguments := '-ServiceOnly';
  if not UninstallSilent and
    (MsgBox(CustomMessage('RemoveSettings'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES) then
    Arguments := Arguments + ' -RemoveSettings';
  if RegValueExists(HKLM, '{#SettingsKey}', 'VendorServicesManual') then
    Arguments := Arguments + ' -RestoreVendorServices';
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM lianli-gui.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  { The app writes these itself for its startup settings, so Setup has no record of them. }
  RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', '{#AppName}');
  RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run', '{#AppName}');
  RegDeleteKeyIncludingSubkeys(HKCU, '{#SettingsKey}');
  Sleep(500);
  if not RunServiceScript(ExpandConstant('{app}\scripts\uninstall-service.ps1'), Arguments, Failure) then
    RaiseException(FmtMessage(CustomMessage('RemoveServiceFailed'), [Failure]));
end;
