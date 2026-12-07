; Windows installer for çevirgeç (Inno Setup 6).
;
; Built by build-installer.ps1, which passes:
;   /DAppVersion=0.5.0      the version shown in "Apps" and in the wizard
;   /DNumericVersion=0.5.0  the same without "-rc1" and the like, for the
;                           file's version information
;   /DOutputName=cevirgec-v0.5.0-windows-x64-setup
;   /DStageDir=<folder>    the exe and the license files to install
;
; Installs for the current user only, under %LOCALAPPDATA%\Programs\cevirgec:
; no administrator rights, and the app can later update itself without them.
; The user's data (cards, settings) lives elsewhere, in %APPDATA%\cevirgec,
; and is only removed if the user says so while uninstalling.

#ifndef AppVersion
  #error Pass /DAppVersion=x.y.z
#endif
#ifndef NumericVersion
  #error Pass /DNumericVersion=x.y.z
#endif
#ifndef OutputName
  #error Pass /DOutputName=...
#endif
#ifndef StageDir
  #error Pass /DStageDir=...
#endif

[Setup]
; Never change AppId: Windows uses it to recognise an installed çevirgeç
; when a newer installer runs, and to find the uninstaller.
AppId={{30F01EFC-519E-4A52-B329-92C05AE1BD1B}
AppName=çevirgeç
AppVersion={#AppVersion}
AppVerName=çevirgeç {#AppVersion}
AppPublisher=çevirgeç contributors
AppPublisherURL=https://github.com/semihturker0/cevirgec
AppSupportURL=https://github.com/semihturker0/cevirgec/issues
AppUpdatesURL=https://github.com/semihturker0/cevirgec/releases
; The installer's own file properties (Explorer → Properties → Details).
VersionInfoVersion={#NumericVersion}
VersionInfoProductName=çevirgeç
VersionInfoProductVersion={#AppVersion}
VersionInfoDescription=çevirgeç Setup
VersionInfoCompany=çevirgeç contributors
DefaultDirName={localappdata}\Programs\cevirgec
DisableDirPage=auto
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=.
OutputBaseFilename={#OutputName}
SetupIconFile=..\..\crates\cevirgec-app\ui\icon\cevirgec.ico
UninstallDisplayIcon={app}\cevirgec.exe
UninstallDisplayName=çevirgeç
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; A running çevirgeç is closed before its files are replaced.
CloseApplications=yes
; The wizard follows the Windows display language (Turkish or English).
ShowLanguageDialog=no

[Languages]
; InfoBeforeFile: a page before installing that says what the app sends
; where (see "Privacy" in the README).
Name: "en"; MessagesFile: "compiler:Default.isl"; InfoBeforeFile: "privacy-en.txt"
Name: "tr"; MessagesFile: "compiler:Languages\Turkish.isl"; InfoBeforeFile: "privacy-tr.txt"

[CustomMessages]
en.DeleteData=Also delete your cards, texts and settings?%n%nChoose No to keep them for a later installation.
tr.DeleteData=Kartların, metinlerin ve ayarların da silinsin mi?%n%nDaha sonra yeniden kurarsan kullanmak için Hayır'ı seç.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{autoprograms}\çevirgeç"; Filename: "{app}\cevirgec.exe"
Name: "{autodesktop}\çevirgeç"; Filename: "{app}\cevirgec.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\cevirgec.exe"; Description: "{cm:LaunchProgram,çevirgeç}"; Flags: nowait postinstall skipifsilent
; An update started from the app ("Restart and update") runs silently with
; /RELAUNCH: open the new version when the files are in place.
Filename: "{app}\cevirgec.exe"; Flags: nowait; Check: ShouldRelaunch

[Code]
function ShouldRelaunch: Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/RELAUNCH') = 0 then
      Result := True;
end;

// After the program files are gone, offer to remove the user's data too.
// Default answer: No. A silent uninstall never deletes it.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: String;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    DataDir := ExpandConstant('{userappdata}\cevirgec');
    if DirExists(DataDir) and not UninstallSilent() then
      if MsgBox(CustomMessage('DeleteData'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        DelTree(DataDir, True, True, True);
  end;
end;
