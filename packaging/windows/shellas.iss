; The Windows setup program: installs ShellAs for the current user, with no
; administrator rights, under %LOCALAPPDATA%\Programs\ShellAs.
;
;   iscc /DAppVersion=0.2.0 /DBuildDir=..\..\target\release /O..\..\dist shellas.iss
;
; The same program updates an installed copy: ShellAs downloads the next
; version's setup and runs it with /VERYSILENT /SUPPRESSMSGBOXES /NORESTART
; /SP- /DIR=<the folder it runs from> /LOG=<install.log> once it has exited,
; then starts itself again if the setup exits 0. It was renamed before 0.1.20
; shipped; from then on AppId must never change, or the update installs a
; second copy beside the first.

#ifndef AppVersion
  #error Pass /DAppVersion=<version>
#endif
#ifndef BuildDir
  #define BuildDir "..\..\target\release"
#endif
#define IconFile AddBackslash(SourcePath) + "..\..\assets\logo\shellas.ico"
; Languages\ChineseSimplified.isl is UTF-8 without a BOM, and has the
; messages of 6.5 onwards.
#if Ver < EncodeVer(6, 5, 0)
  #error Inno Setup 6.5 or later is needed
#endif

[Setup]
AppId=host.agree.shellas
AppName=ShellAs
AppVersion={#AppVersion}
AppVerName=ShellAs {#AppVersion}
AppPublisher=ShellAs
AppPublisherURL=https://github.com/yunerduo/shellas
AppSupportURL=https://github.com/yunerduo/shellas
AppUpdatesURL=https://github.com/yunerduo/shellas/releases
DefaultDirName={autopf}\ShellAs
; An update always passes /DIR with the folder it runs from, so it lands
; beside the copy being replaced even when several copies share this AppId.
; For a setup run by hand, inheriting the registered folder updates that
; copy instead of quietly adding a second one under the default folder.
UsePreviousAppDir=yes
DisableDirPage=auto
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputBaseFilename=ShellAs-{#AppVersion}-windows-x86_64-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\shellas.exe
UninstallDisplayName=ShellAs
; A running ShellAs is closed through the Restart Manager rather than
; making the setup fail on files in use.
CloseApplications=yes
; The setup speaks the language Windows shows, without asking: Simplified
; Chinese on a Chinese Windows, English on any other, as ShellAs itself.
ShowLanguageDialog=no
; Not the language of the copy it replaces: up to 0.1.9-beta.1 every setup
; was English, which would otherwise stay with each installed copy.
UsePreviousLanguage=no
#if FileExists(IconFile)
SetupIconFile={#IconFile}
#endif

[Languages]
; The first is the one for a language not listed.
Name: "english"; MessagesFile: "compiler:Default.isl"
; Not among the translations Inno Setup installs, so kept here: issrc's
; Files/Languages/Unofficial/ChineseSimplified.isl at is-6_7_1, the version
; on the windows-2025 runner. Update it with Inno Setup.
Name: "chinesesimplified"; MessagesFile: "Languages\ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#BuildDir}\shellas.exe"; DestDir: "{app}"; Flags: ignoreversion
; The `shellas` command: 设置 › 外部 CLI copies it onto the PATH.
Source: "{#BuildDir}\shellas-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
; The bastion bridges. 设置 › 堡垒机 copies them from here into a folder in
; the user's profile that keeps its path when ShellAs is upgraded.
Source: "{#BuildDir}\xshell.exe"; DestDir: "{app}\bridge"; Flags: ignoreversion
Source: "{#BuildDir}\putty.exe"; DestDir: "{app}\bridge"; Flags: ignoreversion
Source: "{#BuildDir}\securecrt.exe"; DestDir: "{app}\bridge"; Flags: ignoreversion
Source: "{#BuildDir}\securenetterm.exe"; DestDir: "{app}\bridge"; Flags: ignoreversion

[Icons]
; The AppUserModelID ShellAs gives itself (`set_app_identity`, for its
; notifications): the same here keeps a pinned shortcut and the running
; window one taskbar button.
Name: "{autoprograms}\ShellAs"; Filename: "{app}\shellas.exe"; AppUserModelID: "host.agree.shellas"
Name: "{autodesktop}\ShellAs"; Filename: "{app}\shellas.exe"; AppUserModelID: "host.agree.shellas"; Tasks: desktopicon

[Run]
; Interactive installs only: an update is restarted by ShellAs's own helper,
; which waits for this setup to finish.
Filename: "{app}\shellas.exe"; Description: "{cm:LaunchProgram,ShellAs}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Files a later version added, which this uninstaller does not list.
Type: filesandordirs; Name: "{app}"
; The bastion bridges 设置 › 堡垒机 deployed. Only that folder: the hosts and
; the settings beside it stay.
Type: filesandordirs; Name: "{userappdata}\shellas\bridge"
