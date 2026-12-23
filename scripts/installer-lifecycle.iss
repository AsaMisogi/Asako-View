{ 仅当实际目标文件不可替换时才阻止安装。不要按进程名关闭其它目录的便携版，
  也不要让 Restart Manager 尝试退出 Explorer / COM 宿主。安装和卸载共用此检查。 }
const
  ReaderFile = 'asako-view.exe';
  ShellFile = 'asakoview_shell-{#Version}.dll';
  SetupExit = $8000 + 42;  { 与 tray.rs 的 SETUP_EXIT 对应 }
var
  KeepShell: Boolean;

function OpenExisting(Path: String; Access, Share: Cardinal; Security: NativeInt;
  Creation, Attributes: Cardinal; Template: NativeInt): NativeInt;
  external 'CreateFileW@kernel32.dll stdcall';
function ReleaseHandle(H: NativeInt): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';
function NextTray(Parent, After: HWND; ClassName, Title: String): HWND;
  external 'FindWindowExW@user32.dll stdcall';
function TrayProcess(W: HWND; var Pid: Cardinal): Cardinal;
  external 'GetWindowThreadProcessId@user32.dll stdcall';
function QueryProcess(Access: Cardinal; Inherit: Boolean; Pid: Cardinal): NativeInt;
  external 'OpenProcess@kernel32.dll stdcall';
function ImagePath(H: NativeInt; Flags: Cardinal; Path: String; var Count: Cardinal): Boolean;
  external 'QueryFullProcessImageNameW@kernel32.dll stdcall';
function AskTray(W: HWND; Msg: Cardinal; Param: NativeUInt; Data: NativeInt;
  Flags, Timeout: Cardinal; var Reply: NativeUInt): NativeInt;
  external 'SendMessageTimeoutW@user32.dll stdcall';

function CanReplace(const Path: String): Boolean;
var
  H: NativeInt;
begin
  { OPEN_EXISTING，申请写入和删除权限，不截断、不写入、不独占。只把「不存在」
    当作新安装；共享冲突和权限不足都不能误判为安全。 }
  H := OpenExisting(Path, $40010000, 7, 0, 3, 0, 0);
  Result := H <> -1;
  if Result then ReleaseHandle(H)
  else Result := (DLLGetLastError = 2) or (DLLGetLastError = 3);
end;

function ReaderTray(const Exe: String): HWND;
var
  W: HWND;
  Pid, Count: Cardinal;
  H: NativeInt;
  Path: String;
  Reply: NativeUInt;
begin
  Result := 0;
  W := NextTray(0, 0, 'Static', 'AsakoView.Tray');
  while W <> 0 do begin
    TrayProcess(W, Pid);
    H := QueryProcess($1000, False, Pid);
    if H <> 0 then begin
      try
        Count := 32768;
        SetLength(Path, Count);
        if ImagePath(H, 0, Path, Count) and
           (CompareText(Copy(Path, 1, Count), Exe) = 0) and
           (AskTray(W, SetupExit, 0, 0, 2, 500, Reply) <> 0) and (Reply = 1) then begin
          Result := W;
          Exit;
        end;
      finally
        ReleaseHandle(H);
      end;
    end;
    W := NextTray(0, W, 'Static', 'AsakoView.Tray');
  end;
end;

procedure RequestExit(const Exe: String);
var
  W: HWND;
  Reply: NativeUInt;
  I: Integer;
begin
  W := ReaderTray(Exe);
  if W = 0 then Exit;
  if MsgBox(CustomMessage('AskExit'), mbConfirmation, MB_YESNO) <> IDYES then Exit;
  { 请求被接收不代表已经退出。旧版、取消保存、写回中等情况都由下方检查处理。 }
  if (ReaderTray(Exe) <> W) or (AskTray(W, SetupExit, 1, 0, 2, 500, Reply) = 0) then Exit;
  for I := 1 to 30 do begin
    Sleep(100);
    if CanReplace(Exe) then Exit;
  end;
end;

function SameShell(const Path: String): Boolean;
var
  Existing, Bundled: AnsiString;
  Temp: String;
begin
  { 同版本修复安装：只有已加载的 DLL 与包内逐字节一致时才复用。
    不把同名、损坏或非本包的文件当作健康组件。 }
  Temp := ExpandConstant('{tmp}\') + ShellFile;
  if not FileExists(Temp) then ExtractTemporaryFile(ShellFile);
  Result := LoadStringFromFile(Path, Existing) and LoadStringFromFile(Temp, Bundled)
    and (Existing = Bundled);
end;

function InstallShell: Boolean;
begin
  Result := not KeepShell;
end;

function Blocker(const Dir: String; Removing: Boolean): String;
var
  Item: TFindRec;
  WindowsVersion: TWindowsVersion;
begin
  Result := ReaderFile;
  if not CanReplace(Dir + Result) then Exit;
  Result := 'pdfium.dll';
  if not CanReplace(Dir + Result) then Exit;
  Result := 'asakoview-maintenance.exe';
  if not CanReplace(Dir + Result) then Exit;
  if Removing then begin
    { 旧安装日志可能记录过重启时删除。卸载前一并确认各版本右键组件已释放。 }
    if FindFirst(Dir + 'asakoview_shell*.dll', Item) then begin
      try
        repeat
          Result := Item.Name;
          if not CanReplace(Dir + Result) then Exit;
        until not FindNext(Item);
      finally
        FindClose(Item);
      end;
    end;
  end else begin
    KeepShell := False;
    GetWindowsVersionEx(WindowsVersion);
    if (WindowsVersion.Build >= 22000) and not CanReplace(Dir + ShellFile) then begin
      Result := ShellFile;
      KeepShell := SameShell(Dir + ShellFile);
      if not KeepShell then Exit;
    end;
  end;
  Result := '';
end;

function CheckFiles(Removing, Silent: Boolean): String;
var
  Dir, FileName: String;
  Asked: Boolean;
begin
  Dir := AddBackslash(ExpandConstant('{app}'));
  Asked := False;
  repeat
    FileName := Blocker(Dir, Removing);
    Result := '';
    if FileName = '' then Exit;
    if (FileName = ReaderFile) and not Asked and not Silent then begin
      Asked := True;
      RequestExit(Dir + FileName);
    end else begin
      Log('AsakoView: cannot replace ' + Dir + FileName);
      if FileName = ReaderFile then Result := CustomMessage('ReaderBusy')
      else Result := CustomMessage('ComponentBusy');
      Result := Result + #13#10#13#10 + Dir + FileName;
      { 静默安装不弹窗、不退出任何程序；交互重试每次重新打开文件，不复用旧的进程列表。 }
      if Silent then Exit;
      if MsgBox(Result, mbError, MB_RETRYCANCEL) <> IDRETRY then Exit;
    end;
  until False;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  NeedsRestart := False;
  Result := CheckFiles(False, WizardSilent);
end;

function InitializeUninstall: Boolean;
begin
  Result := CheckFiles(True, UninstallSilent) = '';
end;
