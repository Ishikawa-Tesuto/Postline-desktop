#ifndef PostlineVersion
  #error PostlineVersion is required
#endif
#ifndef PackageDir
  #error PackageDir is required
#endif

[Setup]
AppId=Postline.Desktop
AppName=Postline
AppVersion={#PostlineVersion}
AppPublisher=Postline
AppPublisherURL=https://github.com/Ishikawa-Tesuto/Postline-desktop
DefaultDirName={localappdata}\Programs\Postline Desktop
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile={#PackageDir}\postline.ico
UninstallDisplayIcon={app}\postline.ico
OutputBaseFilename=Postline-{#PostlineVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
ChangesAssociations=yes

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked
Name: "postlineprotocol"; Description: "Open postline:// invitation links in Postline"

[Files]
Source: "{#PackageDir}\Postline.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\libmpv-2.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\LICENSE.LGPL"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\libmpv-NOTICE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\postline.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Postline"; Filename: "{app}\Postline.exe"; IconFilename: "{app}\postline.ico"; WorkingDir: "{app}"
Name: "{userdesktop}\Postline"; Filename: "{app}\Postline.exe"; IconFilename: "{app}\postline.ico"; WorkingDir: "{app}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\postline"; ValueType: string; ValueData: "URL:Postline Invite Protocol"; Tasks: postlineprotocol
Root: HKCU; Subkey: "Software\Classes\postline"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""; Tasks: postlineprotocol
Root: HKCU; Subkey: "Software\Classes\postline\DefaultIcon"; ValueType: string; ValueData: """{app}\postline.ico"",0"; Tasks: postlineprotocol
Root: HKCU; Subkey: "Software\Classes\postline\shell\open\command"; ValueType: string; ValueData: """{app}\Postline.exe"" ""%1"""; Tasks: postlineprotocol

[Run]
Filename: "{app}\Postline.exe"; Description: "Launch Postline"; WorkingDir: "{app}"; Flags: nowait postinstall skipifsilent

[Code]
procedure RemoveOwnedProtocol;
var
  Command: String;
begin
  if RegQueryStringValue(HKCU, 'Software\Classes\postline\shell\open\command', '', Command) and
     (CompareText(Command, '"' + ExpandConstant('{app}\Postline.exe') + '" "%1"') = 0) then
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\postline');
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and not WizardIsTaskSelected('postlineprotocol') then
    RemoveOwnedProtocol;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    RemoveOwnedProtocol;
end;
