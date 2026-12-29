; Inno Setup 7 · 程序安装到系统目录，偏好仅写入发起安装的用户，便携版和安装版使用同一套签名更新文件。
; 安装参数由 build-release.ps1 注入，不在这里维护另一份版本号。
[Setup]
AppId=AsakoView
AppName=AsakoView
AppVersion={#Version}
AppPublisher=朝禊 ASOGI
AppPublisherURL=https://github.com/AsaMisogi/Asako-View
AppUpdatesURL=https://github.com/AsaMisogi/Asako-View/releases
VersionInfoVersion={#Version}.0
DefaultDirName={autopf}\AsakoView
DefaultGroupName=AsakoView
DisableProgramGroupPage=yes
DisableDirPage=no
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#Output}
OutputBaseFilename=AsakoView-v{#Version}-Setup-x64
#ifdef SignToolCmd
; 编译器在嵌入卸载器前调用同一验签入口，缓存与发布附件分开存放。
SignTool={#SignToolCmd}
SignedUninstaller=yes
SignedUninstallerDir={#Source}\inno-cache
SignToolRetryCount=0
#endif
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\asako-view.exe
UninstallDisplayName=AsakoView
ChangesAssociations=yes
DisableWelcomePage=no
WizardStyle=modern dynamic windows11
WizardSizePercent=128,119
WizardImageFile=..\assets\setup.png
WizardImageFileDynamicDark=..\assets\setup.png
WizardSmallImageFile=..\assets\icon.png
WizardSmallImageFileDynamicDark=..\assets\icon.png
WizardBackColor=#FFFFFF
WizardBackColorDynamicDark=#222131
; 只在制包时多做压缩，不改变安装后的程序和运行方式。
Compression=lzma2/normal
SolidCompression=yes
; 不把阅读器和右键宿主交给系统统一关闭，也不安排下次开机替换文件。
CloseApplications=no
AlwaysRestart=no
RestartIfNeededByRun=no
SetupMutex=Global\AsakoView.Setup
RestartApplications=no
ShowLanguageDialog=auto
LanguageDetectionMethod=uilanguage

[Languages]
Name: "zhcn"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
Name: "zhtw"; MessagesFile: "compiler:Languages\ChineseTraditional.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"

[Messages]
zhcn.WelcomeLabel1=安装 AsakoView
zhcn.WelcomeLabel2=把文档、图片和电子书放在同一张书桌上。%n%n安装向导会为这台电脑安装 [name/ver]。你可以选择快捷方式、开机自启动和常用文件格式。%n%n升级前请保存文档，按 Ctrl+Q 或从托盘退出旧版。阅读进度、收藏和设置会保留。
zhcn.WizardSelectDir=安装位置
zhcn.SelectDirDesc=选择 AsakoView 的程序目录
zhcn.SelectDirLabel3=所有用户都可以从开始菜单打开 AsakoView。
zhcn.SelectDirBrowseLabel=推荐使用默认目录。阅读进度和设置单独保存在各自的用户目录中。
zhcn.WizardSelectTasks=启动与文件关联
zhcn.SelectTasksDesc=选择快捷方式、启动偏好和常用文件格式
zhcn.SelectTasksLabel2=勾选后会将 AsakoView 加入「打开方式」。不会更改 Windows 的默认应用。
zhcn.FinishedHeadingLabel=AsakoView 已安装
zhcn.FinishedLabel=你可以从开始菜单打开 AsakoView。%n%n按 Ctrl+, 打开设置，随时调整启动方式、管理可选组件或安装插件。
zhtw.WelcomeLabel1=安裝 AsakoView
zhtw.WelcomeLabel2=在同一個視窗閱讀文件、圖片與電子書。%n%n即將安裝 [name/ver]。你可以選擇捷徑、開機自動啟動及常用檔案格式。%n%n請先儲存文件並從系統匣結束舊版。閱讀進度、收藏與設定都會保留。
zhtw.WizardSelectDir=安裝位置
zhtw.SelectDirDesc=選擇 AsakoView 的程式目錄
zhtw.SelectDirLabel3=所有使用者都可以從開始功能表開啟 AsakoView。
zhtw.SelectDirBrowseLabel=建議使用預設目錄。閱讀進度與設定會各自獨立儲存在使用者目錄中。
zhtw.WizardSelectTasks=啟動與檔案關聯
zhtw.SelectTasksDesc=選擇捷徑、啟動偏好與常用檔案格式
zhtw.SelectTasksLabel2=勾選的格式會加入「開啟檔案」選單，不會變更 Windows 預設應用程式。
zhtw.FinishedHeadingLabel=已安裝 AsakoView
zhtw.FinishedLabel=可從開始功能表開啟 AsakoView。按 Ctrl+, 可管理啟動偏好、選用元件與外掛。
en.WelcomeLabel1=Install AsakoView
en.WelcomeLabel2=Read documents, images and books side by side.%n%nSetup will install [name/ver] for everyone on this PC. You can choose shortcuts, startup options and file types.%n%nSave your work and quit any running copy, including the tray icon. Your reading progress, favorites and settings will be kept.
en.WizardSelectDir=Install location
en.SelectDirDesc=Choose where to install AsakoView
en.SelectDirLabel3=All users on this PC can open AsakoView from the Start menu.
en.SelectDirBrowseLabel=The default folder is recommended. Reading progress and settings are stored separately per user.
en.WizardSelectTasks=Startup and file types
en.SelectTasksDesc=Choose shortcuts, startup options and file types
en.SelectTasksLabel2=Selected file types appear in Open with. Windows defaults stay unchanged.
en.FinishedHeadingLabel=AsakoView is ready
en.FinishedLabel=Open AsakoView from Start. Press Ctrl+, to manage startup, optional components and plugins.
ja.WelcomeLabel1=AsakoView のインストール
ja.WelcomeLabel2=文書も画像も電子書籍も、ひとつのデスクで。%n%nこの PC に [name/ver] をインストールします。ショートカット、自動起動、ファイル形式を選択できます。%n%n編集中の文書を保存し、通知領域を含めて旧版を終了してください。読書位置、お気に入り、設定は保持されます。
ja.WizardSelectDir=インストール先
ja.SelectDirDesc=AsakoView のプログラムフォルダーを選択
ja.SelectDirLabel3=この PC のすべてのユーザーがスタートメニューから AsakoView を開けます。
ja.SelectDirBrowseLabel=既定のフォルダーをおすすめします。読書位置や設定はユーザーごとに個別保存されます。
ja.WizardSelectTasks=起動とファイルの関連付け
ja.SelectTasksDesc=ショートカット、自動起動、ファイル形式の選択
ja.SelectTasksLabel2=選択した形式の「プログラムから開く」に登録します。Windows の既定のアプリは変更しません。
ja.FinishedHeadingLabel=インストールが完了しました
ja.FinishedLabel=スタートから AsakoView を開けます。Ctrl+, で自動起動、追加コンポーネント、プラグインを管理できます。

[CustomMessages]
zhcn.UpdateBlocked=无法确认原安装位置或更新授权，或已安装的版本更新。未替换文件。
zhtw.UpdateBlocked=無法確認原安裝位置或更新授權，或已安裝的版本較新。未取代檔案。
en.UpdateBlocked=The installation path or authorization could not be verified, or a newer version is already installed. No files were replaced.
ja.UpdateBlocked=インストール先または更新の承認を確認できないか、新しいバージョンが既に存在します。ファイルは変更されていません。
zhcn.AskExit=AsakoView 正在运行。要让它正常退出吗？如有未保存的修改，阅读器会先请你确认。
zhtw.AskExit=請先結束此目錄的 AsakoView。現在要求正常結束嗎？如有未儲存的內容，請在閱讀器中確認。
en.AskExit=Ask this copy of AsakoView to quit? Review any unsaved changes in the reader.
ja.AskExit=このフォルダーの AsakoView に終了を依頼しますか？未保存の変更は閲覧画面で確認してください。
zhcn.ReaderBusy=请保存修改，按 Ctrl+Q 或从托盘退出 AsakoView，再点「重试」。只关窗口可能仍在后台运行。若已退出，请检查其他登录用户是否正在使用此程序，以及下方文件的写入权限。
zhtw.ReaderBusy=請先儲存文件，按 Ctrl+Q 或從系統匣選擇「結束 AsakoView」，再按「重試」。只關閉視窗可能仍在背景執行。若已結束，請檢查寫入權限及其他使用者是否仍在使用此版本。
en.ReaderBusy=Save your work, press Ctrl+Q or quit AsakoView from the system tray, then select Retry. Closing a window may leave the app running. If already closed, check write permissions and other signed-in users.
ja.ReaderBusy=文書を保存し、Ctrl+Q または通知領域から AsakoView を終了して再試行してください。ウィンドウを閉じただけではバックグラウンドで動作し続ける場合があります。終了済みの場合は書き込み権限と他のユーザーの利用状況をご確認ください。
zhcn.ComponentBusy=下方文件正被占用或无法写入。请关闭使用它的程序或右键菜单，检查写入权限后重试。不需要重启电脑。
zhtw.ComponentBusy=以下檔案正在使用中或無法寫入。請關閉使用它的程式或右鍵選單，確認寫入權限後重試。無需重新啟動電腦。
en.ComponentBusy=This file is in use or not writable. Close the application or context menu using it, check write access and retry. No PC restart is required.
ja.ComponentBusy=このファイルは使用中か、書き込みできません。関連するアプリや右クリックメニューを閉じ、書き込み権限を確認して再試行してください。PC の再起動は不要です。
zhcn.LaunchProgram=立即打开 %1
zhtw.LaunchProgram=立即開啟 %1
en.LaunchProgram=Launch %1
ja.LaunchProgram=今すぐ %1 を起動
zhcn.Desktop=创建桌面快捷方式
zhtw.Desktop=建立桌面捷徑
en.Desktop=Create a desktop shortcut
ja.Desktop=デスクトップにショートカットを作成
zhcn.Startup=启动选项
zhtw.Startup=啟動選項
en.Startup=Startup options
ja.Startup=起動オプション
zhcn.Autostart=开机自启动（当前用户）
zhtw.Autostart=開機自動啟動（目前使用者）
en.Autostart=Start when I sign in
ja.Autostart=サインイン時に自動起動

zhcn.Books=文档与电子书
zhtw.Books=文件與電子書
en.Books=Documents and books
ja.Books=文書と電子書籍
zhcn.Pictures=图片
zhtw.Pictures=圖片
en.Pictures=Images
ja.Pictures=画像
zhcn.Defaults=在 Windows 中确认默认应用
zhtw.Defaults=在 Windows 中確認預設應用程式
en.Defaults=Review default apps in Windows
ja.Defaults=Windows の既定のアプリを確認
zhcn.Error=程序已安装，但启动或文件关联设置未完成。请在阅读器设置中重试。
zhtw.Error=已安裝程式，但啟動或檔案關聯設定未完成。請在設定中重試。
en.Error=Installed, but startup or file registration failed. Retry in Settings.
ja.Error=インストール済みです。設定から自動起動とファイルの関連付けを確認してください。

[Tasks]
Name: "desktopicon"; Description: "{cm:Desktop}"; GroupDescription: "{cm:Startup}"; Flags: unchecked
Name: "autostart"; Description: "{cm:Autostart}"; GroupDescription: "{cm:Startup}"; Flags: unchecked
Name: "jpg"; Description: "JPEG  (.jpg / .jpeg)"; GroupDescription: "{cm:Pictures}"
Name: "png"; Description: "PNG  (.png)"; GroupDescription: "{cm:Pictures}"
Name: "gif"; Description: "GIF  (.gif)"; GroupDescription: "{cm:Pictures}"
Name: "bmp"; Description: "BMP  (.bmp)"; GroupDescription: "{cm:Pictures}"
Name: "webp"; Description: "WebP  (.webp)"; GroupDescription: "{cm:Pictures}"
Name: "tif"; Description: "TIFF  (.tif / .tiff)"; GroupDescription: "{cm:Pictures}"
Name: "pdf"; Description: "PDF  (.pdf)"; GroupDescription: "{cm:Books}"
Name: "epub"; Description: "EPUB  (.epub)"; GroupDescription: "{cm:Books}"
Name: "cbz"; Description: "CBZ  (.cbz)"; GroupDescription: "{cm:Books}"
Name: "txt"; Description: "Text  (.txt)"; GroupDescription: "{cm:Books}"
Name: "md"; Description: "Markdown  (.md)"; GroupDescription: "{cm:Books}"; Flags: unchecked
Name: "html"; Description: "HTML  (.html / .htm)"; GroupDescription: "{cm:Books}"; Flags: unchecked
Name: "svg"; Description: "SVG  (.svg)"; GroupDescription: "{cm:Books}"; Flags: unchecked
Name: "csv"; Description: "CSV / TSV  (.csv / .tsv)"; GroupDescription: "{cm:Books}"; Flags: unchecked
Name: "css"; Description: "CSS  (.css)"; GroupDescription: "{cm:Books}"; Flags: unchecked
Name: "json"; Description: "JSON / XML  (.json / .xml)"; GroupDescription: "{cm:Books}"; Flags: unchecked
Name: "presentation"; Description: "PowerPoint  (.pptx / .ppt / .pps / .pot …)"; GroupDescription: "{cm:Books}"; Flags: unchecked
Name: "office"; Description: "Word / Excel  (.docx / .xlsx)"; GroupDescription: "{cm:Books}"; Flags: unchecked
Name: "kindle"; Description: "Kindle  (.mobi / .azw / .azw3)"; GroupDescription: "{cm:Books}"; Flags: unchecked

[Files]
Source: "{#Source}\asakoview-maintenance.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\asako-view.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\asakoview_shell-{#Version}.dll"; DestDir: "{app}"; Flags: ignoreversion; Check: InstallShell; MinVersion: 10.0.22000
Source: "{#Source}\Explorer\*"; DestDir: "{app}\Explorer"; Flags: ignoreversion recursesubdirs; MinVersion: 10.0.22000
Source: "{#Source}\pdfium.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\PDFium\*"; DestDir: "{app}\PDFium"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{autoprograms}\AsakoView"; Filename: "{app}\asako-view.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\AsakoView"; Filename: "{app}\asako-view.exe"; WorkingDir: "{app}"; Tasks: desktopicon; Check: ManualSetup

[Run]
Filename: "{app}\asako-view.exe"; Description: "{cm:LaunchProgram,AsakoView}"; Flags: nowait postinstall skipifsilent; Check: ManualSetup
Filename: "ms-settings:defaultapps?registeredAppUser=AsakoView"; Description: "{cm:Defaults}"; Flags: shellexec nowait postinstall skipifsilent; Check: Registered

[UninstallRun]
Filename: "{app}\asako-view.exe"; Parameters: "--remove-integration"; Flags: runhidden waituntilterminated skipifdoesntexist; RunOnceId: "AsakoViewRemoveIntegration"

[Code]
var
  Formats: String;
  IsRegistered: Boolean;
  LeftList, RightList: TNewCheckListBox;
  SplitAt: Integer;
  StartupChecked: Boolean;

{ 不接受协调者指定的任意目录，必须与系统级 64 位 Inno 卸载记录完全一致。 }
function ExistingInstall(var Dir: String): Boolean;
begin
  Result := RegQueryStringValue(HKLM64,
    'Software\Microsoft\Windows\CurrentVersion\Uninstall\AsakoView_is1',
    'InstallLocation', Dir);
end;

#include "installer-lifecycle.iss"

{ 以发起安装的用户为准，不沿用上次安装向导记住的旧勾选状态。
  显式传入 /TASKS、/MERGETASKS 或 /LOADINF 的无人值守安装优先。 }
function ExplicitTasks: Boolean;
var
  I: Integer;
  S: String;
begin
  Result := True;
  for I := 1 to ParamCount do begin
    S := Uppercase(ParamStr(I));
    if (Pos('/TASKS=', S) = 1) or (Pos('/MERGETASKS=', S) = 1) or
       (Pos('/LOADINF=', S) = 1) then Exit;
  end;
  Result := False;
end;

{ 页面只重新排版，不维护另一份选项表。任务名称、命令行参数、静默安装和
  升级选择仍交给 Inno。按分组标题分列，后续给任一组添加格式无需修改索引。 }
function NewColumn(X, W: Integer): TNewCheckListBox;
begin
  Result := TNewCheckListBox.Create(WizardForm);
  Result.Parent := WizardForm.TasksList.Parent;
  Result.SetBounds(X, WizardForm.TasksList.Top, W, WizardForm.TasksList.Height);
  Result.BorderStyle := bsNone;
  Result.Color := WizardForm.TasksList.Color;
  Result.MinItemHeight := ScaleY(24);
  Result.Flat := True;
end;

procedure LayoutTasks;
var
  I, W, N: Integer;
  Text: String;
  List: TNewCheckListBox;
begin
  if LeftList <> nil then Exit;
  with WizardForm.TasksList do begin
    W := (Width - ScaleX(20)) div 2;
    LeftList := NewColumn(Left, W);
    RightList := NewColumn(Left + Width - W, W);
    List := LeftList;
    SplitAt := Items.Count;
    for I := 0 to Items.Count - 1 do begin
      Text := ItemCaption[I];
      if Text = CustomMessage('Books') then begin
        SplitAt := I;
        List := RightList;
      end;
      if (Text = CustomMessage('Books')) or (Text = CustomMessage('Pictures')) or
         (Text = CustomMessage('Startup')) then begin
        N := List.AddGroup(Text, '', 0, nil);
        List.ItemFontStyle[N] := [fsBold];
      end else
        List.AddCheckBox(Text, '', 0, Checked[I], ItemEnabled[I], False, False, nil);
    end;
    Visible := False;
  end;
end;

procedure InitializeWizard;
begin
  { 高 DPI 下也让页眉图标留有内边距，避免紧贴标题栏和右边缘。 }
  with WizardForm.WizardSmallBitmapImage do begin
    SetBounds(Left - ScaleX(4), Top + ScaleY(9), Width - ScaleY(18), Height - ScaleY(18));
  end;
end;

procedure CurPageChanged(CurPageID: Integer);
var
  Code: Integer;
begin
  if not ManualSetup then Exit;
  if (CurPageID <> wpSelectTasks) or WizardSilent then Exit;
  if not StartupChecked and not ExplicitTasks then begin
    if ExecAsOriginalUser(ExpandConstant('{sys}\reg.exe'),
        'query "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v AsakoView',
        '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0) then
      WizardSelectTasks('autostart')
    else
      WizardSelectTasks('!autostart');
    StartupChecked := True;
  end;
  LayoutTasks;
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  I: Integer;
begin
  Result := True;
  if (CurPageID <> wpSelectTasks) or (LeftList = nil) then Exit;
  with WizardForm.TasksList do
    for I := 0 to Items.Count - 1 do begin
      if I < SplitAt then Checked[I] := LeftList.Checked[I]
      else Checked[I] := RightList.Checked[I - SplitAt];
    end;
end;

{ 确认页按三组汇总，而不是在长滚动框中再次列出所有扩展名。 }
function UpdateReadyMemo(Space, NewLine, MemoUserInfoInfo, MemoDirInfo, MemoTypeInfo,
  MemoComponentsInfo, MemoGroupInfo, MemoTasksInfo: String): String;
var
  I, P: Integer;
  Heading, Values, S: String;
begin
  Result := MemoDirInfo;
  if not ManualSetup then Exit;
  Heading := '';
  Values := '';
  with WizardForm.TasksList do
    for I := 0 to Items.Count - 1 do begin
      S := ItemCaption[I];
      if (S = CustomMessage('Startup')) or (S = CustomMessage('Books')) or
         (S = CustomMessage('Pictures')) then begin
        if Values <> '' then Result := Result + NewLine + NewLine + Heading + NewLine + Space + Values;
        Heading := S;
        Values := '';
      end else if Checked[I] then begin
        P := Pos('  (', S);
        if P > 0 then S := Copy(S, 1, P - 1);
        if Values <> '' then begin
          if Heading = CustomMessage('Startup') then Values := Values + NewLine + Space
          else Values := Values + '  ·  ';
        end;
        Values := Values + S;
      end;
    end;
  if Values <> '' then Result := Result + NewLine + NewLine + Heading + NewLine + Space + Values;
end;

function Registered: Boolean;
begin
  Result := ManualSetup and IsRegistered;
end;

procedure AddFormat(TaskName, Extensions: String);
begin
  if WizardIsTaskSelected(TaskName) then Formats := Formats + Extensions + ',';
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
  Args: String;
begin
  { 应用内升级不重新注册默认任务，不碰原用户的文件关联或自启；只由原权限协调者启动。 }
  if (CurStep <> ssPostInstall) or not ManualSetup then Exit;
  Formats := '';
  AddFormat('pdf', 'pdf');
  AddFormat('epub', 'epub');
  AddFormat('cbz', 'cbz');
  AddFormat('txt', 'txt');
  AddFormat('md', 'md');
  AddFormat('html', 'html,htm');
  AddFormat('svg', 'svg');
  AddFormat('csv', 'csv,tsv');
  AddFormat('css', 'css');
  AddFormat('json', 'json,xml');
  AddFormat('jpg', 'jpg,jpeg');
  AddFormat('png', 'png');
  AddFormat('gif', 'gif');
  AddFormat('bmp', 'bmp');
  AddFormat('webp', 'webp');
  AddFormat('tif', 'tif,tiff');
  AddFormat('office', 'docx,xlsx');
  AddFormat('presentation', 'pptx,ppsx,potx,ppt,pps,pot,pptm,ppsm,potm');
  AddFormat('kindle', 'mobi,azw,azw3');
  { 应用和安装器共用一份扩展名白名单及注册实现。已注册项随目录迁移。 }
  Args := '--register-formats=' + Formats;
  if not WizardSilent or ExplicitTasks then begin
    if WizardIsTaskSelected('autostart') then
      Args := Args + ' --autostart=on'
    else
      Args := Args + ' --autostart=off';
  end;
  if not ExecAsOriginalUser(ExpandConstant('{app}\asako-view.exe'), Args,
     ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then begin
    Log('AsakoView startup or file registration failed');
    SuppressibleMsgBox(CustomMessage('Error'), mbError, MB_OK, IDOK);
  end else
    IsRegistered := (Formats <> '') or RegValueExists(HKCU, 'Software\RegisteredApplications', 'AsakoView');
end;
