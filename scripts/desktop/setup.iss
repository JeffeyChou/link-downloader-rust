[Setup]
AppId=JeffeyChou.LinkDownloaderRust
AppName=Link Downloader
AppVersion={#Version}
DefaultDirName={localappdata}\Programs\Link Downloader
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
DisableProgramGroupPage=yes
OutputBaseFilename={#Package}
OutputDir={#Destination}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=no
#ifdef Sign
SignTool=bridge
SignedUninstaller=yes
#endif

[Files]
Source: "{#Files}\dl.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Files}\Install.cmd"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Files}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Link Downloader\Install or repair"; Filename: "{app}\Install.cmd"
Name: "{autoprograms}\Link Downloader\Get update"; Filename: "{app}\dl.exe"; Parameters: "gopeed update"

[Run]
Filename: "{app}\Install.cmd"; Description: "Install missing Gopeed, yt-dlp and FFmpeg, then pair"; Flags: shellexec postinstall skipifsilent nowait

[Code]
function InitializeUninstall(): Boolean;
var
  ResultCode: Integer;
begin
  Result := True;
  if UninstallSilent then exit;
  if MsgBox('Finish downloads first. Stop the companion and remove startup and pairing files? Accounts and downloads are kept. Remove dl bridge in Gopeed separately.', mbConfirmation, MB_YESNO) <> IDYES then begin
    Result := False;
    exit;
  end;
  Result := Exec(ExpandConstant('{app}\dl.exe'), 'gopeed uninstall --stop', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) and (ResultCode = 0);
  if not Result then MsgBox('Could not stop the companion. Finish all transfers and retry.', mbError, MB_OK);
end;
