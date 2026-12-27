; IconCorner Inno Setup 6 インストーラー定義
; バージョン番号は Cargo.toml を単一の正とする（/DAppVersion=x.y.z 指定または自動読み取り）

#ifndef AppVersion
  #define CargoFile FileOpen("..\Cargo.toml")
  #define AppVersion ""
  #sub ReadCargoVersion
    #define Line Trim(FileRead(CargoFile))
    #if Copy(Line, 1, 7) == "version" && Pos("=", Line) > 0 && AppVersion == ""
      #define Val Trim(Copy(Line, Pos("=", Line) + 1))
      #define AppVersion StringChange(Val, '"', "")
    #endif
  #endsub
  #for {0; !FileEof(CargoFile) && AppVersion == ""; 0} ReadCargoVersion
  #expr FileClose(CargoFile)
#endif

#if AppVersion == ""
  #error "Cargo.toml からバージョン番号を読み取れませんでした。"
#endif

#define AppName "IconCorner"
#define AppExeName "iconcorner.exe"
#define AppMutexName "Local\IconCorner_SingleInstance_Mutex"

[Setup]
AppId={{8E7B4C91-3D2A-4F5E-A912-6C4D8F10E3B7}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=IconCorner
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
MinVersion=10.0
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile=..\LICENSE
SetupIconFile=..\assets\iconcorner.ico
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName}
OutputDir=Output
OutputBaseFilename=IconCorner-Setup-{#AppVersion}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
AppMutex={#AppMutexName}
CloseApplications=yes
CloseApplicationsFilter=iconcorner.exe
RestartApplications=no
UsePreviousTasks=yes

[Languages]
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"

[Tasks]
Name: "autostart"; Description: "Windows 起動時に自動で開始する"; GroupDescription: "追加のオプション:"; Flags: checkedonce

[Files]
Source: "..\target\release\{#AppExeName}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExeName}"

[Registry]
; 自動起動が選択された場合のみ Run キーへ登録（引用符付き）
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "{#AppName}"; ValueData: """{app}\{#AppExeName}"""; Flags: uninsdeletevalue; Tasks: autostart
; アプリ内から後から有効化した場合も含め、アンインストール時に自動起動登録を確実に削除する
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "{#AppName}"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"; ValueName: "{#AppName}"; Flags: dontcreatekey uninsdeletevalue

[Run]
Filename: "{app}\{#AppExeName}"; Description: "{#AppName} を今すぐ開始する"; Flags: nowait postinstall skipifsilent

[Code]
const
  WM_CLOSE = $0010;
  TrayClassName = 'IconCornerTrayHostWindow';

// 実行中の IconCorner があれば安全に終了を促し、ミューテックス解放まで短時間待機する。
// 終了できなかった場合は Inno Setup 標準の AppMutex チェックが検出して保護する。
procedure CloseRunningIconCorner();
var
  Hwnd: HWND;
  Retries: Integer;
begin
  Hwnd := FindWindowByClassName(TrayClassName);
  if Hwnd <> 0 then
  begin
    PostMessage(Hwnd, WM_CLOSE, 0, 0);
    Retries := 0;
    while CheckForMutexes('{#AppMutexName}') and (Retries < 30) do
    begin
      Sleep(100);
      Retries := Retries + 1;
    end;
  end;
end;

function InitializeSetup(): Boolean;
begin
  CloseRunningIconCorner();
  Result := True;
end;

function InitializeUninstall(): Boolean;
begin
  CloseRunningIconCorner();
  Result := True;
end;
