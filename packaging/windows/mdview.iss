#ifndef AppVersion
  #error AppVersion must be supplied by the release workflow
#endif
#ifndef SourceDir
  #error SourceDir must be supplied by the release workflow
#endif
[Setup]
AppId={{5B847AD5-F6D4-4771-B357-2B7B3F173F42}
AppName=mdeditor
AppVersion={#AppVersion}
AppPublisher=mdeditor contributors
AppPublisherURL=https://github.com/JorgeAgar/mdeditor-rs
DefaultDirName={localappdata}\Programs\mdeditor
DefaultGroupName=mdeditor
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputDir=dist
OutputBaseFilename=mdeditor-v{#AppVersion}-windows-x86_64-setup
SetupIconFile=..\..\assets\icon.ico
UninstallDisplayIcon={app}\mdeditor.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ChangesAssociations=yes
CloseApplications=yes

[Tasks]
Name: "fileassociation"; Description: "Add mdeditor to Open with for Markdown files"; Flags: unchecked
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "{#SourceDir}\mdeditor.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\mdeditor-pdf.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\docs\releases.md"; DestDir: "{app}"; DestName: "RELEASES.md"; Flags: ignoreversion

[Icons]
Name: "{group}\mdeditor"; Filename: "{app}\mdeditor.exe"
Name: "{autodesktop}\mdeditor"; Filename: "{app}\mdeditor.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\mdeditor.Markdown"; ValueType: string; ValueData: "Markdown document"; Flags: uninsdeletekey; Tasks: fileassociation
Root: HKCU; Subkey: "Software\Classes\mdeditor.Markdown\DefaultIcon"; ValueType: string; ValueData: "{app}\mdeditor.exe,0"; Tasks: fileassociation
Root: HKCU; Subkey: "Software\Classes\mdeditor.Markdown\shell\open\command"; ValueType: string; ValueData: """{app}\mdeditor.exe"" ""%1"""; Tasks: fileassociation
Root: HKCU; Subkey: "Software\Classes\.md\OpenWithProgids"; ValueType: none; ValueName: "mdeditor.Markdown"; Flags: uninsdeletevalue; Tasks: fileassociation
Root: HKCU; Subkey: "Software\Classes\.markdown\OpenWithProgids"; ValueType: none; ValueName: "mdeditor.Markdown"; Flags: uninsdeletevalue; Tasks: fileassociation
Root: HKCU; Subkey: "Software\Classes\.mdx\OpenWithProgids"; ValueType: none; ValueName: "mdeditor.Markdown"; Flags: uninsdeletevalue; Tasks: fileassociation
Root: HKCU; Subkey: "Software\Classes\.mdown\OpenWithProgids"; ValueType: none; ValueName: "mdeditor.Markdown"; Flags: uninsdeletevalue; Tasks: fileassociation
Root: HKCU; Subkey: "Software\Classes\.mkd\OpenWithProgids"; ValueType: none; ValueName: "mdeditor.Markdown"; Flags: uninsdeletevalue; Tasks: fileassociation
