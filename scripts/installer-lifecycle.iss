{ 仅当实际目标文件不可替换时才阻止安装。不要按进程名关闭其它目录的便携版，
  也不要让 Restart Manager 尝试退出 Explorer / COM 宿主。安装和卸载共用此检查。 }
const
  ReaderFile = 'asako-view.exe';
  ShellFile = 'asakoview_shell-{#Version}.dll';
  SetupExit = $8000 + 42;  { 与 tray.rs 的 SETUP_EXIT 对应 }
var
  KeepShell, HandedOff: Boolean;
  UpgradeToken: String;
  InstallLock: NativeInt;
  LockedDir: String;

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

function UpgradeEvent(Access: Cardinal; Inherit: Boolean; Name: String): NativeInt;
  external 'OpenEventW@kernel32.dll stdcall';
function NotifyReader(H: NativeInt): Boolean;
  external 'SetEvent@kernel32.dll stdcall';
function WaitReader(H: NativeInt; Milliseconds: Cardinal): Cardinal;
  external 'WaitForSingleObject@kernel32.dll stdcall';

function ManualSetup: Boolean;
begin
  Result := UpgradeToken = '';
end;

function InitializeSetup: Boolean;
var
  I, J: Integer;
  S: String;
begin
  Result := False;
  for I := 1 to ParamCount do begin
    S := ParamStr(I);
    if Pos('/ASVUPDATE=', Uppercase(S)) = 1 then begin
      if not ManualSetup then Exit;
      UpgradeToken := Copy(S, 12, Length(S));
      if Length(UpgradeToken) <> 32 then Exit;
      for J := 1 to 32 do
        if Pos(UpgradeToken[J], '0123456789abcdef') = 0 then Exit;
    end;
  end;
  Result := True;
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := not ManualSetup and ((PageID = wpSelectDir) or (PageID = wpSelectTasks)
    or (PageID = wpWelcome) or (PageID = wpFinished));
end;

function ValidTarget(const Dir: String): Boolean;
var
  Existing: String;
  Current, Target: Int64;
begin
  Result := False;
  if not ManualSetup then begin
    if not ExistingInstall(Existing) then Exit;
    if CompareText(AddBackslash(Existing), Dir) <> 0 then Exit;
  end;
  { 助手可能多年未更新；拒绝降级依据是当前目录的主程序 PE，而非旧卸载记录。
    手工安装仍允许同版修复；受控更新只能升版。 }
  if not FileExists(Dir + ReaderFile) then begin
    Result := ManualSetup;
    Exit;
  end;
  if not GetPackedVersion(Dir + ReaderFile, Current) then Exit;
  if not StrToVersion('{#Version}.0', Target) then Exit;
  Result := (ComparePackedVersion(Current, Target) < 0) or
    (ManualSetup and (ComparePackedVersion(Current, Target) = 0));
end;

function TakeLock(const Dir: String): Boolean;
begin
  { 与 Rust 维护助手共用路径。独占打开与两个方向的共享检查互斥，不依赖锁文件是否残留。 }
  if (InstallLock <> 0) and (InstallLock <> -1) then begin
    if CompareText(LockedDir, Dir) = 0 then begin
      Result := True;
      Exit;
    end;
    ReleaseHandle(InstallLock);
    InstallLock := 0;
  end;
  if not DirExists(Dir) then begin
    Result := ManualSetup;
    Exit;
  end;
  InstallLock := OpenExisting(Dir + '.asakoview-install.lock', $40000000, 0, 0, 4, 0, 0);
  Result := InstallLock <> -1;
  LockedDir := Dir;
end;

procedure ReleaseLock;
begin
  if (InstallLock <> 0) and (InstallLock <> -1) then ReleaseHandle(InstallLock);
  InstallLock := 0;
end;

procedure DeinitializeSetup;
begin
  ReleaseLock;
end;

procedure DeinitializeUninstall;
begin
  ReleaseLock;
end;

function Handoff: Boolean;
var
  Prefix: String;
  ReadyEvent, GoEvent: NativeInt;
begin
  Result := False;
  Prefix := 'Local\AsakoView.Update.' + UpgradeToken + '.';
  ReadyEvent := UpgradeEvent(2, False, Prefix + 'Ready');
  if ReadyEvent = 0 then Exit;
  try
    GoEvent := UpgradeEvent($00100000, False, Prefix + 'Go');
    if GoEvent = 0 then Exit;
    try
      { 协调者持有原进程句柄，确认退出后才回 Go；未收到绝不能继续安装。 }
      if not NotifyReader(ReadyEvent) then Exit;
      Result := WaitReader(GoEvent, 125000) = 0;
    finally
      ReleaseHandle(GoEvent);
    end;
  finally
    ReleaseHandle(ReadyEvent);
  end;
end;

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
    if (FileName = ReaderFile) and not Asked and not Silent and ManualSetup then begin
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
var
  Dir: String;
begin
  NeedsRestart := False;
  Dir := AddBackslash(ExpandConstant('{app}'));
  Result := CustomMessage('UpdateBlocked');
  if not ValidTarget(Dir) or not TakeLock(Dir) then Exit;
  if not ManualSetup and not HandedOff then begin
    HandedOff := Handoff;
    if not HandedOff then Exit;
  end;
  if not ValidTarget(Dir) then Exit;
  Result := CheckFiles(False, WizardSilent or not ManualSetup);
end;

function InitializeUninstall: Boolean;
begin
  Result := TakeLock(AddBackslash(ExpandConstant('{app}'))) and
    (CheckFiles(True, UninstallSilent) = '');
end;
