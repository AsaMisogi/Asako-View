; Inno Setup 7 · 按当前用户安装，便携版和安装版使用同一套签名更新文件。
; 安装参数由 build-release.ps1 注入，不在这里维护另一份版本号。
[Setup]
AppId=AsakoView
AppName=AsakoView
AppVersion={#Version}
AppPublisher=朝禊 ASOGI
AppPublisherURL=https://github.com/AsaMisogi/Asako-View
AppUpdatesURL=https://github.com/AsaMisogi/Asako-View/releases
VersionInfoVersion={#Version}.0
DefaultDirName={localappdata}\Programs\AsakoView
DefaultGroupName=AsakoView
DisableProgramGroupPage=yes
DisableDirPage=no
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#Output}
OutputBaseFilename=AsakoView-v{#Version}-Setup-x64
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\asako-view.exe
UninstallDisplayName=AsakoView
ChangesAssociations=yes
WizardStyle=modern dynamic
WizardSizePercent=115,115
Compression=lzma2/fast
SolidCompression=yes
CloseApplications=yes
RestartApplications=no
ShowLanguageDialog=auto
LanguageDetectionMethod=uilanguage

[Languages]
Name: "zhcn"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
Name: "zhtw"; MessagesFile: "compiler:Languages\ChineseTraditional.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"

[CustomMessages]
zhcn.Formats=注册打开方式（保留现有注册，不更改 Windows 默认应用）
zhtw.Formats=註冊開啟方式（保留現有註冊，不變更 Windows 預設應用程式）
en.Formats=Register file types (keep existing registrations and Windows defaults)
ja.Formats=開く形式を登録（現在の登録と Windows の既定値は維持）
zhcn.Defaults=在 Windows 中确认默认应用
zhtw.Defaults=在 Windows 中確認預設應用程式
en.Defaults=Review default apps in Windows
ja.Defaults=Windows の既定のアプリを確認
zhcn.Error=程序已安装，但未完成文件注册。可在「设置 → 文件关联」重试。
zhtw.Error=已安裝程式，但未完成檔案註冊。請在設定中重試。
en.Error=Installed, but file registration failed. Retry in Settings.
ja.Error=インストール済みです。設定からファイルの関連付けをやり直してください。

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "pdf"; Description: "PDF  (.pdf)"; GroupDescription: "{cm:Formats}"
Name: "epub"; Description: "EPUB  (.epub)"; GroupDescription: "{cm:Formats}"
Name: "cbz"; Description: "CBZ  (.cbz)"; GroupDescription: "{cm:Formats}"
Name: "txt"; Description: "Text  (.txt)"; GroupDescription: "{cm:Formats}"
Name: "md"; Description: "Markdown  (.md)"; GroupDescription: "{cm:Formats}"; Flags: unchecked
Name: "jpg"; Description: "JPEG  (.jpg / .jpeg)"; GroupDescription: "{cm:Formats}"
Name: "png"; Description: "PNG  (.png)"; GroupDescription: "{cm:Formats}"
Name: "gif"; Description: "GIF  (.gif)"; GroupDescription: "{cm:Formats}"
Name: "bmp"; Description: "BMP  (.bmp)"; GroupDescription: "{cm:Formats}"
Name: "webp"; Description: "WebP  (.webp)"; GroupDescription: "{cm:Formats}"
Name: "tif"; Description: "TIFF  (.tif / .tiff)"; GroupDescription: "{cm:Formats}"
Name: "office"; Description: "Word / Excel  (.docx / .xlsx)"; GroupDescription: "{cm:Formats}"; Flags: unchecked
Name: "kindle"; Description: "Kindle  (.mobi / .azw / .azw3)"; GroupDescription: "{cm:Formats}"; Flags: unchecked

[Files]
Source: "{#Source}\asako-view.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\pdfium.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\PDFium\*"; DestDir: "{app}\PDFium"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{userprograms}\AsakoView"; Filename: "{app}\asako-view.exe"; WorkingDir: "{app}"
Name: "{userdesktop}\AsakoView"; Filename: "{app}\asako-view.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\asako-view.exe"; Description: "{cm:LaunchProgram,AsakoView}"; Flags: nowait postinstall skipifsilent
Filename: "ms-settings:defaultapps?registeredAppUser=AsakoView"; Description: "{cm:Defaults}"; Flags: shellexec nowait postinstall skipifsilent unchecked; Check: Registered

[UninstallRun]
Filename: "{app}\asako-view.exe"; Parameters: "--remove-integration"; Flags: runhidden waituntilterminated skipifdoesntexist; RunOnceId: "AsakoViewRemoveIntegration"

[Code]
var
  Formats: String;
  IsRegistered: Boolean;

function Registered: Boolean;
begin
  Result := IsRegistered;
end;

procedure AddFormat(TaskName, Extensions: String);
begin
  if WizardIsTaskSelected(TaskName) then Formats := Formats + Extensions + ',';
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  if CurStep <> ssPostInstall then Exit;
  Formats := '';
  AddFormat('pdf', 'pdf');
  AddFormat('epub', 'epub');
  AddFormat('cbz', 'cbz');
  AddFormat('txt', 'txt');
  AddFormat('md', 'md');
  AddFormat('jpg', 'jpg,jpeg');
  AddFormat('png', 'png');
  AddFormat('gif', 'gif');
  AddFormat('bmp', 'bmp');
  AddFormat('webp', 'webp');
  AddFormat('tif', 'tif,tiff');
  AddFormat('office', 'docx,xlsx');
  AddFormat('kindle', 'mobi,azw,azw3');
  { 应用和安装器共用一份扩展名白名单及注册实现。已注册项随目录迁移。 }
  if not Exec(ExpandConstant('{app}\asako-view.exe'), '--register-formats=' + Formats,
     ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then begin
    Log('AsakoView file registration failed');
    SuppressibleMsgBox(CustomMessage('Error'), mbError, MB_OK, IDOK);
  end else
    IsRegistered := RegValueExists(HKCU, 'Software\RegisteredApplications', 'AsakoView');
end;
