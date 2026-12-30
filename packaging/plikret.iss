; Plikret installer (Inno Setup 6). Build: packaging/build.ps1
;
; The installer itself runs with the rights of the current user. The vault is
; bound to that account, and updates replace files in the program directory, so
; the directory has to belong to the user. In a protected place, such as Program
; Files, Windows asks once for consent to create that directory; nothing else
; runs with administrator rights.
;
; Silent installation: Plikret-setup.exe /VERYSILENT /DIR="D:\Plikret"
;   /DATADIR="D:\Data"                   data outside the program directory
;   /MODE=window|background|autostart    work after the window is closed
;   /UPDATES=auto|notify|off             handling of new versions

#ifndef Version
  #error Pass the version with /DVersion=x.y.z
#endif
#ifndef Id
  #define Id "{B7E3C1D4-5A0F-4C62-9E1B-2F6D8A94C7E5}"
#endif

[Setup]
AppId={{#Id}
AppName=Plikret
AppVersion={#Version}
AppVerName=Plikret
AppPublisher=Beziworld
AppPublisherURL=https://github.com/Beziworld/plikret
AppSupportURL=https://github.com/Beziworld/plikret/issues
AppUpdatesURL=https://github.com/Beziworld/plikret/releases
VersionInfoVersion={#Version}
DefaultDirName={code:DefaultDir}
DisableProgramGroupPage=yes
DisableDirPage=no
DisableWelcomePage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
#ifdef Signed
; The command comes from packaging/build.ps1 and signs the installer and the uninstaller.
SignTool=authenticode
#endif
OutputDir=..\dist
OutputBaseFilename=Plikret-{#Version}-setup
SetupIconFile=..\crates\app\assets\plikret.ico
UninstallDisplayIcon={app}\plikret-app.exe
WizardStyle=modern
WizardImageFile=wizard.bmp
WizardSmallImageFile=wizard-small.bmp
Compression=lzma2/max
SolidCompression=yes
ChangesEnvironment=yes
; The program closes itself and its files are moved aside, see PrepareToInstall and MoveAside.
CloseApplications=no
RestartIfNeededByRun=no

[Languages]
Name: "pl"; MessagesFile: "compiler:Languages\Polish.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
pl.DataTitle=Dane programu
en.DataTitle=Program data
pl.DataText=Gdzie trzymać profile serwerów, sejf z hasłami, historię i kopie zapasowe?
en.DataText=Where should server profiles, the password vault, history and backups be kept?
pl.DataHint=Program nie zapisuje niczego w AppData. Miejsce można zmienić później w Ustawieniach.
en.DataHint=The program writes nothing to AppData. The place can be changed later in Settings.
pl.DataBeside=W katalogu programu (cały program z danymi można przenieść razem)
en.DataBeside=In the program directory (the program and its data can be moved together)
pl.DataElsewhere=W innym katalogu
en.DataElsewhere=In another directory
pl.DataDirText=Wybierz katalog na dane. Jeśli są w nim już dane Plikreta, program ich użyje.
en.DataDirText=Choose the directory for data. If it already holds data of Plikret, the program will use it.
pl.DataSuffix=-dane
en.DataSuffix=-data
pl.DataBad=Podaj pełną ścieżkę do katalogu, w którym możesz zapisywać.
en.DataBad=Enter the full path of a directory you can write to.
pl.AppBad=Nie możesz zapisywać w tym katalogu, a nie jest on pusty. Wybierz nowy lub pusty katalog.
en.AppBad=You cannot write to this directory and it is not empty. Choose a new or an empty directory.
pl.AppName=Ścieżka katalogu programu nie może zawierać znaku %.
en.AppName=The path of the program directory cannot contain the character %.
pl.Consent=Windows chroni ten katalog i przed instalacją poprosi o zgodę administratora.%nInstalator utworzy katalog i nada do niego prawa Twojemu kontu.%nPóźniejsze aktualizacje nie będą już o nic pytać.
en.Consent=Windows protects this directory and will ask for administrator consent.%nThe installer will create it and give your account access to it.%nLater updates will not ask for anything.
pl.ConsentMissing=Katalog %1 nie został utworzony, bo zabrakło zgody administratora. Kliknij Wstecz i spróbuj ponownie albo wybierz katalog, w którym możesz zapisywać.
en.ConsentMissing=The directory %1 was not created, because administrator consent was not given. Click Back and try again, or choose a directory you can write to.
pl.ModeTitle=Praca w tle
en.ModeTitle=Background work
pl.ModeText=Co ma się dziać po zamknięciu okna?
en.ModeText=What should happen after the window is closed?
pl.ModeHint=Plikret nie instaluje usługi systemowej: działa na Twoim koncie, dlatego sejf z hasłami pozostaje chroniony. Wybór można zmienić w Ustawieniach.
en.ModeHint=Plikret installs no system service: it runs under your account, so the password vault stays protected. The choice can be changed in Settings.
pl.ModeWindow=Program kończy pracę (transfery działają tylko przy otwartym programie)
en.ModeWindow=The program ends (transfers run only while the program is open)
pl.ModeBackground=Program działa dalej w tle, z ikoną przy zegarze
en.ModeBackground=The program keeps working in the background, with an icon next to the clock
pl.ModeAutostart=Program działa stale: w tle i od zalogowania do Windows
en.ModeAutostart=The program always works: in the background and since signing in to Windows
pl.UpdatesTitle=Aktualizacje
en.UpdatesTitle=Updates
pl.UpdatesText=Jak traktować nowe wersje?
en.UpdatesText=How should new versions be handled?
pl.UpdatesHint=Nowe wersje pochodzą z wydań w serwisie GitHub i muszą mieć podpis autora. Program pyta tylko o numer wersji i nie wysyła danych o Tobie.
en.UpdatesHint=New versions come from releases on GitHub and must be signed by the author. The program only asks for the version number and sends no data about you.
pl.UpdatesAuto=Instaluj w tle, gdy okno jest zamknięte i nic nie jest przesyłane
en.UpdatesAuto=Install in the background when the window is closed and nothing is being transferred
pl.UpdatesNotify=Tylko powiadamiaj
en.UpdatesNotify=Only notify
pl.UpdatesOff=Nie sprawdzaj
en.UpdatesOff=Do not check
pl.PathTask=Dodaj polecenie "plikret" do zmiennej PATH (terminal, Claude Code)
en.PathTask=Add the "plikret" command to PATH (terminal, Claude Code)
pl.CloseFailed=Plikret nadal działa. Zamknij go i spróbuj ponownie.
en.CloseFailed=Plikret is still running. Close it and try again.
pl.ConfigFailed=Program jest zainstalowany, ale nie udało się zapisać wybranych ustawień. Sprawdź je w Ustawieniach programu.
en.ConfigFailed=The program is installed, but the chosen settings could not be saved. Check them in the program settings.
pl.InUse=Polecenie plikret jest używane przez terminal albo agenta. Zamknij je i spróbuj ponownie.
en.InUse=The plikret command is used by a terminal or an agent. Close it and try again.
pl.RemoveData=Czy usunąć także dane programu?%n%n%1%n%nProfile serwerów, zapisane hasła, historia i kopie zapasowe zostaną usunięte bezpowrotnie.
en.RemoveData=Remove the program data as well?%n%n%1%n%nServer profiles, saved passwords, history and backups will be removed permanently.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "path"; Description: "{cm:PathTask}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: ignoreversion; BeforeInstall: MoveAside

[Icons]
Name: "{autoprograms}\Plikret"; Filename: "{app}\plikret-app.exe"
Name: "{autodesktop}\Plikret"; Filename: "{app}\plikret-app.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\plikret-app.exe"; Description: "{cm:LaunchProgram,Plikret}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Files that appeared together with later versions.
Type: filesandordirs; Name: "{app}\.update"
Type: files; Name: "{app}\plikret*.exe"
Type: files; Name: "{app}\*.txt"

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  FixedDrive = 3;

var
  DataPage, ModePage, UpdatesPage: TInputOptionWizardPage;
  DataDirPage: TInputDirWizardPage;
  DataBefore: String;

function GetDriveType(Root: String): Cardinal; external 'GetDriveTypeW@kernel32.dll stdcall';

{ The first fixed drive without the system, or the system drive when there is no other. }
function ProgramDrive: String;
var
  Index: Integer;
begin
  Result := ExpandConstant('{sd}');
  for Index := Ord('D') to Ord('Z') do
    if (GetDriveType(Chr(Index) + ':\') = FixedDrive) and (CompareText(Chr(Index) + ':', ExpandConstant('{sd}')) <> 0) then
    begin
      Result := Chr(Index) + ':';
      Exit;
    end;
end;

{ The constant autopf would point to AppData, because the installer runs without administrator rights. }
function DefaultDir(Param: String): String;
begin
  if CompareText(ProgramDrive, ExpandConstant('{sd}')) = 0 then
    Result := ExpandConstant('{commonpf}\Plikret')
  else
    Result := ProgramDrive + '\Program Files\Plikret';
end;

function SuggestedDataDir: String;
begin
  Result := ProgramDrive + '\Plikret' + CustomMessage('DataSuffix');
end;

{ Settings of an existing installation belong to the user and stay unchanged. }
function IsUpdate: Boolean;
begin
  Result := FileExists(ExpandConstant('{app}\plikret.toml')) or DirExists(ExpandConstant('{app}\data'));
end;

function Selected(Name, Values: String; Default: Integer): Integer;
var
  Value: String;
  Index: Integer;
begin
  Result := Default;
  Value := Lowercase(ExpandConstant('{param:' + Name + '|}'));
  for Index := 0 to 2 do
    if (Value <> '') and (Value = Copy(Values, Index * 11 + 1, Length(Value))) and (Trim(Copy(Values, Index * 11 + 1, 11)) = Value) then
      Result := Index;
end;

procedure InitializeWizard;
var
  Given: String;
begin
  DataPage := CreateInputOptionPage(wpSelectDir, CustomMessage('DataTitle'), CustomMessage('DataText'), CustomMessage('DataHint'), True, False);
  DataPage.Add(CustomMessage('DataBeside'));
  DataPage.Add(CustomMessage('DataElsewhere'));
  DataPage.SelectedValueIndex := 0;
  DataDirPage := CreateInputDirPage(DataPage.ID, CustomMessage('DataTitle'), CustomMessage('DataText'), CustomMessage('DataDirText'), False, '');
  DataDirPage.Add('');
  Given := ExpandConstant('{param:DATADIR|}');
  if Given <> '' then
  begin
    DataPage.SelectedValueIndex := 1;
    DataDirPage.Values[0] := Given;
  end;

  ModePage := CreateInputOptionPage(DataDirPage.ID, CustomMessage('ModeTitle'), CustomMessage('ModeText'), CustomMessage('ModeHint'), True, False);
  ModePage.Add(CustomMessage('ModeWindow'));
  ModePage.Add(CustomMessage('ModeBackground'));
  ModePage.Add(CustomMessage('ModeAutostart'));
  ModePage.SelectedValueIndex := Selected('MODE', 'window     background autostart  ', 0);

  UpdatesPage := CreateInputOptionPage(ModePage.ID, CustomMessage('UpdatesTitle'), CustomMessage('UpdatesText'), CustomMessage('UpdatesHint'), True, False);
  UpdatesPage.Add(CustomMessage('UpdatesAuto'));
  UpdatesPage.Add(CustomMessage('UpdatesNotify'));
  UpdatesPage.Add(CustomMessage('UpdatesOff'));
  UpdatesPage.SelectedValueIndex := Selected('UPDATES', 'auto       notify     off        ', 0);
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := ((PageID = DataPage.ID) or (PageID = DataDirPage.ID) or (PageID = ModePage.ID) or (PageID = UpdatesPage.ID)) and IsUpdate;
  if (PageID = DataDirPage.ID) and (DataPage.SelectedValueIndex = 0) then
    Result := True;
end;

{ Tries the closest existing directory, without leaving anything behind. }
function CanWrite(Dir: String): Boolean;
var
  Probe: String;
begin
  while (not DirExists(Dir)) and (Length(Dir) > 3) do
    Dir := ExtractFileDir(Dir);
  { A directory can be allowed where files are not, as in the root of the system drive. }
  Probe := AddBackslash(Dir) + 'plikret-' + IntToStr(Random(1000000));
  Result := CreateDir(Probe);
  if Result then
    RemoveDir(Probe);
end;

function IsFullPath(Dir: String): Boolean;
begin
  Result := (Length(Dir) > 3) and ((Copy(Dir, 2, 2) = ':\') or (Copy(Dir, 1, 2) = '\\'));
end;

function IsEmptyDir(Dir: String): Boolean;
var
  Entry: TFindRec;
begin
  Result := True;
  if FindFirst(AddBackslash(Dir) + '*', Entry) then
  try
    repeat
      if (Entry.Name <> '.') and (Entry.Name <> '..') then
        Result := False;
    until not FindNext(Entry);
  finally
    FindClose(Entry);
  end;
end;

{ Access is changed only for a new or an empty directory, never for one that already serves something else. }
function AppDirProblem(Dir: String): String;
begin
  Result := '';
  if CanWrite(Dir) then
    Exit;
  if Pos('%', Dir) > 0 then
    Result := CustomMessage('AppName')
  else if (Length(RemoveBackslashUnlessRoot(Dir)) <= 3) or not IsEmptyDir(Dir) then
    Result := CustomMessage('AppBad');
end;

{ Leaves the directory to the system, administrators and the user of the program. }
function AccessArguments(Dir: String): String;
begin
  Result := '"' + Dir + '" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F "' + GetEnv('USERDOMAIN') + '\' + GetUserNameString + ':(OI)(CI)F"';
end;

function CreateProtectedDir(Dir: String): Boolean;
var
  Arguments: String;
  Code: Integer;
begin
  Arguments := '/d /s /c "mkdir "' + Dir + '" 2>nul & "' + ExpandConstant('{sys}\icacls.exe') + '" ' + AccessArguments(Dir) + '"';
  Result := ShellExec('runas', ExpandConstant('{sys}\cmd.exe'), Arguments, '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0) and CanWrite(Dir);
end;

function DataDirProblem: String;
begin
  Result := '';
  if (DataPage.SelectedValueIndex = 1) and not (IsFullPath(DataDirPage.Values[0]) and CanWrite(DataDirPage.Values[0])) then
    Result := CustomMessage('DataBad');
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  Problem: String;
begin
  Problem := '';
  if CurPageID = wpSelectDir then
    Problem := AppDirProblem(WizardDirValue);
  if CurPageID = DataDirPage.ID then
    Problem := DataDirProblem;
  Result := Problem = '';
  if not Result then
    SuppressibleMsgBox(Problem, mbError, MB_OK, IDOK)
  else if (CurPageID = DataPage.ID) and (DataDirPage.Values[0] = '') then
    DataDirPage.Values[0] := SuggestedDataDir;
end;

function UpdateReadyMemo(Space, NewLine, MemoUserInfoInfo, MemoDirInfo, MemoTypeInfo, MemoComponentsInfo, MemoGroupInfo, MemoTasksInfo: String): String;
var
  Data: String;
begin
  Result := MemoDirInfo;
  if not CanWrite(WizardDirValue) then
    Result := Result + NewLine + NewLine + CustomMessage('Consent');
  if not IsUpdate then
  begin
    Data := AddBackslash(WizardDirValue) + 'data';
    if DataPage.SelectedValueIndex = 1 then
      Data := DataDirPage.Values[0];
    Result := Result + NewLine + NewLine + CustomMessage('DataTitle') + ':' + NewLine + Space + Data;
    Result := Result + NewLine + NewLine + CustomMessage('ModeTitle') + ':' + NewLine + Space + ModePage.CheckListBox.ItemCaption[ModePage.SelectedValueIndex];
    Result := Result + NewLine + NewLine + CustomMessage('UpdatesTitle') + ':' + NewLine + Space + UpdatesPage.CheckListBox.ItemCaption[UpdatesPage.SelectedValueIndex];
  end;
  if MemoTasksInfo <> '' then
    Result := Result + NewLine + NewLine + MemoTasksInfo;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
  Dir: String;
begin
  Result := '';
  Dir := RemoveBackslashUnlessRoot(ExpandConstant('{app}'));
  if not IsUpdate then
    Result := DataDirProblem;
  if Result = '' then
    Result := AppDirProblem(Dir);
  if (Result = '') and not CanWrite(Dir) and not CreateProtectedDir(Dir) then
    Result := FmtMessage(CustomMessage('ConsentMissing'), [Dir]);
  if (Result = '') and FileExists(ExpandConstant('{app}\plikret-app.exe')) then
    if not Exec(ExpandConstant('{app}\plikret-app.exe'), '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
      Result := CustomMessage('CloseFailed');
end;

{ A command used by an agent cannot be overwritten, but it can be moved. The program removes it later. }
procedure MoveAside;
var
  Target, Old: String;
begin
  Target := ExpandConstant(CurrentFileName);
  if (ExtractFileExt(Target) = '.exe') and FileExists(Target) then
  begin
    Old := ExpandConstant('{app}\.update\old-setup-') + GetDateTimeString('yyyymmddhhnnss', #0, #0);
    ForceDirectories(Old);
    RenameFile(Target, Old + '\' + ExtractFileName(Target));
  end;
end;

{ A new directory outside the user profile would be writable for other accounts of this computer. }
procedure CreateProgramDir;
var
  Dir: String;
  Code: Integer;
begin
  Dir := RemoveBackslashUnlessRoot(ExpandConstant('{app}'));
  if DirExists(Dir) or not ForceDirectories(Dir) then
    Exit;
  if not Exec(ExpandConstant('{sys}\icacls.exe'), AccessArguments(Dir), '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
    Log('Restricting access to the program directory failed.');
end;

function Quoted(Text: String): String;
begin
  StringChangeEx(Text, '\', '\\', True);
  StringChangeEx(Text, '"', '\"', True);
  Result := '"' + Text + '"';
end;

{ Lists of directories are compared entry by entry, so similar names are never touched. }
function WithoutDir(List, Dir: String): String;
begin
  Result := ';' + List + ';';
  StringChangeEx(Result, ';' + Dir + ';', ';', True);
  while (Length(Result) > 0) and (Result[1] = ';') do
    Delete(Result, 1, 1);
  while (Length(Result) > 0) and (Result[Length(Result)] = ';') do
    Delete(Result, Length(Result), 1);
end;

procedure ChangePath(Add: Boolean);
var
  List, Changed, Dir: String;
begin
  Dir := ExpandConstant('{app}');
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', List) then
    List := '';
  if (Pos(';' + Lowercase(Dir) + ';', ';' + Lowercase(List) + ';') > 0) = Add then
    Exit;
  if not Add then
    Changed := WithoutDir(List, Dir)
  else if List = '' then
    Changed := Dir
  else if List[Length(List)] = ';' then
    Changed := List + Dir
  else
    Changed := List + ';' + Dir;
  RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Changed);
end;

procedure SaveChoices;
var
  Arguments: String;
  Lines: TArrayOfString;
  Code: Integer;
  Saved: Boolean;
begin
  Saved := True;
  if DataPage.SelectedValueIndex = 1 then
  begin
    SetArrayLength(Lines, 1);
    Lines[0] := 'data_dir = ' + Quoted(RemoveBackslashUnlessRoot(DataDirPage.Values[0]));
    Saved := SaveStringsToUTF8FileWithoutBOM(ExpandConstant('{app}\plikret.toml'), Lines, False);
  end;
  Saved := Saved and Exec(ExpandConstant('{app}\plikret.exe'), 'config language ' + ActiveLanguage, '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
  Arguments := 'config set';
  case ModePage.SelectedValueIndex of
    0: Arguments := Arguments + ' --background false';
    1: Arguments := Arguments + ' --background true --autostart false';
    2: Arguments := Arguments + ' --background true --autostart true';
  end;
  case UpdatesPage.SelectedValueIndex of
    0: Arguments := Arguments + ' --updates auto';
    1: Arguments := Arguments + ' --updates notify';
    2: Arguments := Arguments + ' --updates off';
  end;
  Saved := Saved and Exec(ExpandConstant('{app}\plikret.exe'), Arguments, '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
  if not Saved then
    SuppressibleMsgBox(CustomMessage('ConfigFailed'), mbInformation, MB_OK, IDOK);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssInstall then
  begin
    if IsUpdate then
      DataBefore := 'yes';
    CreateProgramDir;
  end;
  if CurStep = ssPostInstall then
  begin
    if DataBefore = '' then
      SaveChoices;
    if WizardIsTaskSelected('path') then
      ChangePath(True);
  end;
end;

{ ---- Uninstallation ---- }

function DataDir: String;
var
  Content: AnsiString;
  Lines: TStringList;
  Index: Integer;
  Line: String;
begin
  Result := ExpandConstant('{app}\data');
  if LoadStringFromFile(ExpandConstant('{app}\plikret.toml'), Content) then
  begin
    Lines := TStringList.Create;
    Lines.Text := UTF8Decode(Content);
    for Index := 0 to Lines.Count - 1 do
    begin
      Line := Trim(Lines[Index]);
      if Pos('data_dir', Line) = 1 then
      begin
        Line := Trim(Copy(Line, Pos('=', Line) + 1, Length(Line)));
        if (Length(Line) > 2) and (Line[1] = '"') then
        begin
          Line := Copy(Line, 2, Length(Line) - 2);
          StringChangeEx(Line, '\\', '\', True);
          StringChangeEx(Line, '\"', '"', True);
        end
        else
          Line := Copy(Line, 2, Length(Line) - 2);
        if IsFullPath(Line) then
          Result := Line
        else
          Result := ExpandConstant('{app}\') + Line;
      end;
    end;
    Lines.Free;
  end;
end;

function InUse(File: String): Boolean;
var
  Moved: String;
begin
  Result := False;
  if not FileExists(File) then
    Exit;
  Moved := File + '.check';
  { A running program can be copied, but not deleted. }
  Result := not FileCopy(File, Moved, False);
  if not Result then
  begin
    Result := not DeleteFile(File);
    if not Result then
      RenameFile(Moved, File)
    else
      DeleteFile(Moved);
  end;
end;

function InitializeUninstall: Boolean;
var
  Code: Integer;
begin
  Result := not FileExists(ExpandConstant('{app}\plikret-app.exe'));
  while not Result do
  begin
    Result := Exec(ExpandConstant('{app}\plikret-app.exe'), '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
    if not Result and (SuppressibleMsgBox(CustomMessage('CloseFailed'), mbError, MB_RETRYCANCEL, IDCANCEL) <> IDRETRY) then
      Exit;
  end;
  while InUse(ExpandConstant('{app}\plikret.exe')) do
    if SuppressibleMsgBox(CustomMessage('InUse'), mbError, MB_RETRYCANCEL, IDCANCEL) <> IDRETRY then
    begin
      Result := False;
      Exit;
    end;
end;

{ Removes only what the program created, because the directory could have been chosen by the user. }
procedure RemoveData(Dir: String);
var
  Names: TStringList;
  Index: Integer;
begin
  DelTree(AddBackslash(Dir) + 'plikret.db*', False, True, False);
  DeleteFile(AddBackslash(Dir) + 'vault.json');
  Names := TStringList.Create;
  Names.CommaText := 'logs,backups,drafts,work,reports';
  for Index := 0 to Names.Count - 1 do
    DelTree(AddBackslash(Dir) + Names[Index], True, True, True);
  Names.Free;
  RemoveDir(Dir);
  DeleteFile(ExpandConstant('{app}\plikret.toml'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command, Dir: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    if RegQueryStringValue(HKCU, RunKey, 'Plikret', Command) and (Pos(Lowercase('"' + ExpandConstant('{app}\plikret-app.exe') + '"'), Lowercase(Command)) = 1) then
      RegDeleteValue(HKCU, RunKey, 'Plikret');
    ChangePath(False);
  end;
  if CurUninstallStep = usPostUninstall then
  begin
    Dir := DataDir;
    { Closing the question and an unattended removal keep the data. }
    if FileExists(AddBackslash(Dir) + 'plikret.db') and not UninstallSilent then
      if MsgBox(FmtMessage(CustomMessage('RemoveData'), [Dir]), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        RemoveData(Dir);
    RemoveDir(ExpandConstant('{app}'));
  end;
end;
