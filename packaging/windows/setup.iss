[Setup]
AppId={{879B7149-32EC-4FA4-A501-A64FCDF2B398}
AppName=rs-termix (internal VPN test)
AppVersion={#Version}
DefaultDirName={autopf64}\rs-termix
DisableDirPage=yes
UsePreviousAppDir=no
PrivilegesRequired=admin
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
OutputDir={#OutputDir}
OutputBaseFilename={#OutputName}
Compression=lzma2
SolidCompression=yes
LicenseFile={#Stage}\notices\NOTICES.md
CloseApplications=yes
UninstallDisplayIcon={app}\rs-termix.exe
[Files]
Source: "{#Stage}\service.ps1"; DestName: "prepare-service.ps1"; Flags: dontcopy
Source: "{#Stage}\rs-termix.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\vpn\*"; DestDir: "{app}\vpn"; Flags: ignoreversion
Source: "{#Stage}\vpn\openvpn\*"; DestDir: "{app}\vpn\openvpn"; Flags: ignoreversion
Source: "{#Stage}\drivers\*"; DestDir: "{app}\vpn\drivers"; Flags: ignoreversion recursesubdirs
Source: "{#Stage}\notices\*"; DestDir: "{app}\vpn\notices"; Flags: ignoreversion recursesubdirs
Source: "{#Stage}\drivers.ps1"; DestDir: "{app}"
Source: "{#Stage}\service.ps1"; DestDir: "{app}"
[Icons]
; The AppUserModelID is the one desktop notifications are sent under.
Name: "{autoprograms}\rs-termix"; Filename: "{app}\rs-termix.exe"; AppUserModelID: "io.github.rs-termix.desktop"
[Code]
procedure ServiceAction(Script, Action: String);
var Code: Integer;
begin
  if not Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File "' + Script + '" -Action ' + Action,
    '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
    RaiseException('VPN setup step ' + Action + ' failed; setup cannot continue.');
end;
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if CompareText(RemoveBackslashUnlessRoot(WizardDirValue), ExpandConstant('{autopf64}\rs-termix')) <> 0 then begin
    Result := 'The privileged VPN service requires the fixed Program Files installation path.';
    Exit;
  end;
  try
    ExtractTemporaryFile('prepare-service.ps1');
    ServiceAction(ExpandConstant('{tmp}\prepare-service.ps1'), 'Prepare');
  except
    Result := GetExceptionMessage;
  end;
end;
procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then begin
    ServiceAction(ExpandConstant('{app}\drivers.ps1'), 'Install');
    ServiceAction(ExpandConstant('{app}\service.ps1'), 'Install');
  end;
end;
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then begin
    ServiceAction(ExpandConstant('{app}\service.ps1'), 'Remove');
    ServiceAction(ExpandConstant('{app}\drivers.ps1'), 'Remove');
  end;
end;
