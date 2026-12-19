# This Source Code Form is subject to the Mozilla Public License, v. 2.0.
[CmdletBinding()]
param([string]$Package)
$ErrorActionPreference='Stop'
$root=(Get-Item -LiteralPath (Split-Path -Parent $PSScriptRoot)).FullName
if(!$Package){$Package=Join-Path $root 'dist\MyActivity.exe'}
$package=(Get-Item -LiteralPath $Package).FullName
$testBase=Join-Path $root 'tests\.scratch'
[IO.Directory]::CreateDirectory($testBase)|Out-Null
if((Get-Item -LiteralPath $testBase).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Unsafe fixture parent.'}
$fixture=Join-Path $testBase ('package-'+[Guid]::NewGuid().ToString('N'))
$local=Join-Path $fixture 'local'
$roaming=Join-Path $fixture 'roaming'
$isolated=Join-Path $fixture 'single'
foreach($p in @($local,$roaming,$isolated)){[IO.Directory]::CreateDirectory($p)|Out-Null}
$exe=Join-Path $isolated 'MyActivity.exe'
[IO.File]::Copy($package,$exe,$false)
function Run-App([string]$Command='', [string]$InputText='') {
    $psi=[Diagnostics.ProcessStartInfo]::new()
    $psi.FileName=$exe
    $psi.Arguments=$Command
    $psi.WorkingDirectory=$isolated
    $psi.UseShellExecute=$false
    $psi.CreateNoWindow=$true
    $psi.RedirectStandardInput=$true
    $psi.RedirectStandardOutput=$true
    $psi.RedirectStandardError=$true
    $psi.StandardOutputEncoding=[Text.Encoding]::UTF8
    $psi.StandardErrorEncoding=[Text.Encoding]::UTF8
    if($psi.PSObject.Properties['StandardInputEncoding']){
        $psi.StandardInputEncoding=[Text.UTF8Encoding]::new($false)
    }
    $psi.EnvironmentVariables['PATH']=Join-Path $env:SystemRoot 'System32'
    $psi.EnvironmentVariables['LOCALAPPDATA']=$local
    $psi.EnvironmentVariables['APPDATA']=$roaming
    $psi.EnvironmentVariables['USERPROFILE']=$fixture
    $psi.EnvironmentVariables['TEMP']=$fixture
    $psi.EnvironmentVariables['TMP']=$fixture
    $process=[Diagnostics.Process]::Start($psi)
    try{
        $a=$process.StandardOutput.ReadToEndAsync()
        $b=$process.StandardError.ReadToEndAsync()
        if($InputText){$process.StandardInput.Write($InputText)}
        $process.StandardInput.Close()
        if(!$process.WaitForExit(15000)){
            $process.Kill()
            throw 'The isolated MyActivity test executable did not exit.'
        }
        @{Code=$process.ExitCode;Out=$a.Result;Error=$b.Result}
    }finally{$process.Dispose()}
}
function Require($Condition,[string]$Message){if(!$Condition){throw $Message}}
function No-AppState {
   Require (@(Get-ChildItem -LiteralPath $local -Force).Count -eq 0) 'Unexpected runtime, vault, settings or plugin files.'
   Require (@(Get-ChildItem -LiteralPath $roaming -Force).Count -eq 0) 'Unexpected Windows Startup files.'
}
$version=Run-App '--version'
$manifest=Get-Content -Raw -Encoding utf8 -LiteralPath (Join-Path $root 'Cargo.toml')
$packageVersion=[regex]::Match($manifest,'(?m)^version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"').Groups[1].Value
Require ($packageVersion -and $version.Code -eq 0 -and $version.Out.Trim() -ceq "MyActivity $packageVersion (Rust)") 'Unexpected EXE version.'
$x=Run-App '' ("No"+[char]10+"8"+[char]10)
Require ($x.Code -eq 0 -and !$x.Error -and $x.Out.Contains('Configure MyActivity automatically?') -and $x.Out.Contains('MyActivity  /  Home')) 'Welcome No did not fall through to Home.'
$helper=if($x.Out.Contains('Helper in another copy')){'Helper in another copy'}else{'Start helper'}
$names=@('Run once',$helper,'Status rules','Windows Startup','Discord account','Language / ','Automatic setup','Exit')
$at=0
foreach($name in $names){
    $j=$x.Out.IndexOf($name,$at,[StringComparison]::Ordinal)
    Require ($j -ge 0) ('Unexpected Home menu order near '+$name)
    $at=$j+$name.Length
}
Require (!$x.Out.Contains([string][char]27)) 'ANSI or unprocessed console escapes in redirected output.'
No-AppState
$x=Run-App '' ("No"+[char]10+"3"+[char]10+"7"+[char]10+"8"+[char]10)
Require ($x.Code -eq 0 -and $x.Out.Contains('Idle threshold') -and $x.Out.Contains('15 min')) 'Status rules did not open or return.'
No-AppState
$x=Run-App '' ("No"+[char]10+"4"+[char]10+[char]10+"8"+[char]10)
Require ($x.Code -eq 0 -and $x.Out.Contains('Link Discord and save access')) 'Startup did not explain how to verify persistent access.'
No-AppState
$x=Run-App '--background'
Require ($x.Code -eq 0 -and !$x.Out -and !$x.Error) 'Unlinked Windows Startup is not quiet.'
No-AppState
$x=Run-App '--internal-worker' ("not-a-mode"+[char]10)
Require ($x.Code -eq 0 -and !$x.Out -and !$x.Error) 'An invalid helper message was not rejected quietly.'
No-AppState
$x=Run-App '--bogus'
Require ($x.Code -eq 1 -and $x.Error.Contains('Open MyActivity.exe')) 'Unknown arguments did not give a clear error.'
No-AppState
$x=Run-App '--verify-package'
Require ($x.Code -eq 0 -and !$x.Error -and $x.Out.Contains('No Discord account')) ('Packaged native smoke failed: '+$x.Error)
$dlls=@(Get-ChildItem -LiteralPath (Join-Path $local 'MyActivityRust\runtime') -Filter '*.dll' -Recurse -File)
Require ($dlls.Count -eq 2) 'Package did not extract exactly its two bundled DLLs.'
$runtime=$dlls|Where-Object Name -EQ 'discord_partner_sdk.dll'
Require ((Get-FileHash -LiteralPath $runtime.FullName -Algorithm SHA256).Hash -ieq '9bce2e3cbe2cf31672eb1c0f94fcc18cd05522e82b8c34ae65a6b538e0561720') 'Unexpected extracted Discord DLL digest.'
Require (!(Test-Path -LiteralPath (Join-Path $local 'MyActivityRust\presence-v1'))) 'No profile should exist after package verification.'
Require (!(Test-Path -LiteralPath (Join-Path $local 'DiscordPhoenix'))) 'No Sunbird installation should be touched by this probe.'
Require (@(Get-ChildItem -LiteralPath $roaming -Force).Count -eq 0) 'No Startup should exist after package verification.'
# This deliberately damages only the verifier's own copied runtime to check the error path.
$f=$runtime.FullName
$fs=[IO.File]::Open($f,[IO.FileMode]::Open,[IO.FileAccess]::Write,[IO.FileShare]::None)
try{$fs.WriteByte(0);$fs.Flush()}finally{$fs.Dispose()}
$x=Run-App '--verify-package'
Require ($x.Code -eq 1 -and $x.Error.Contains('runtime file is damaged') -and !$x.Out) 'Modified runtime was not rejected safely.'
Require ((Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash -ine '9bce2e3cbe2cf31672eb1c0f94fcc18cd05522e82b8c34ae65a6b538e0561720') 'Modified data was silently replaced.'
'PASS: one copied EXE, no Bun, first-run No, menu order, rules, Startup guard, quiet background, invalid helper/CLI handling, signed SDK unpack/bind, tampered runtime rejected.'
# Pick Russian in the bilingual welcome without writing a profile, then reopen.
$ru=Run-App '' ("3"+[char]10+"2"+[char]10+"2"+[char]10+"8"+[char]10)
Require ($ru.Code -eq 0 -and !$ru.Error -and $ru.Out.Contains('Главное меню')) 'Russian menu did not render after choosing the language.'
Require (!$ru.Out.Contains([string][char]27)) 'Russian fallback emitted ANSI.'
$ru=Run-App '' ("2"+[char]10+"8"+[char]10)
Require ($ru.Code -eq 0 -and !$ru.Error -and $ru.Out.Contains('Настроить MyActivity автоматически?')) 'Russian language did not survive re-opening.'
$ru=Run-App '--help'
Require ($ru.Out.Contains("MyActivity $packageVersion (Rust)")) 'Localized help did not show the package version.'
Require ($ru.Code -eq 0 -and $ru.Out.Contains('Откройте MyActivity.exe')) 'Localized CLI help did not use the saved language.'
$pref=Join-Path $local 'MyActivityRust\presence-v1'
$prefFiles=@(Get-ChildItem -LiteralPath $pref -Force -File)
Require (@($prefFiles | Where-Object Name -eq 'locale.txt').Count -eq 1) 'Expected exactly one language preference.'
Require (!(Test-Path -LiteralPath (Join-Path $pref 'profile.json'))) 'Language changes cannot create an account profile.'
Require (@(Get-ChildItem -LiteralPath $roaming -Force).Count -eq 0) 'Language changes cannot enable Startup.'
'PASS: Russian persistence, translated Home/rules/help, no ANSI or account writes.'
'Isolated fixture: '+$fixture
