# This Source Code Form is subject to the Mozilla Public License, v. 2.0.
[CmdletBinding()]
param(
    [string]$SdkZip,
    [string]$Zig,
    [string]$Output = 'dist\MyActivity.exe',
    [switch]$Offline
)
$ErrorActionPreference='Stop'
$root=(Get-Item -LiteralPath (Split-Path -Parent $PSScriptRoot)).FullName
$zigExe=if($Zig){(Get-Item -LiteralPath $Zig).FullName}
if($zigExe -and (&$zigExe version).Trim() -ne '0.15.2'){throw 'Use the official Zig 0.15.2 release.'}
$dest=[IO.Path]::GetFullPath([IO.Path]::Combine($root,$Output))
if(!$dest.StartsWith($root+'\',[StringComparison]::OrdinalIgnoreCase) -or [IO.Path]::GetExtension($dest) -ine '.exe'){
    throw 'Output must be an EXE within this project.'
}
if(Test-Path -LiteralPath $dest){throw 'Use a new output path; the existing executable was not replaced.'}
function PlainDirectory([string]$Path) {
    if(!(Test-Path -LiteralPath $Path)){[IO.Directory]::CreateDirectory($Path) | Out-Null}
    $item=Get-Item -LiteralPath $Path
    if(!$item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)){
        throw 'A build directory is not an ordinary directory.'
    }
}
$private=Join-Path $root 'private-sdk'
$include=Join-Path $private 'include'
$stage=Join-Path $root ('target\native-package-'+[Guid]::NewGuid().ToString('N'))
foreach($dir in @($private,$include,(Join-Path $root 'target'),$stage,(Split-Path -Parent $dest))){PlainDirectory $dir}
function Confirm-Asset($destination,$rules){
    $item=Get-Item -LiteralPath $destination
    if($item.PSIsContainer -or $item.Attributes -band [IO.FileAttributes]::ReparsePoint -or $item.Length -ne $rules.Length){
        throw 'A pinned SDK file is invalid.'
    }
    if((Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash -ine $rules.Hash){throw 'Pinned Discord SDK digest mismatch.'}
}
$files=@(
    @{ Name='(?:^|/)include/cdiscord.h$'; Path=(Join-Path $include 'cdiscord.h');
       Length=133635; Hash='70b26b89ce0d7708e63ed05f9900de0f1e419fcae940884c1e01c34d0ac076a2' },
    @{ Name='(?:^|/)bin/release/discord_partner_sdk.dll$'; Path=(Join-Path $private 'discord_partner_sdk.dll');
       Length=10020792; Hash='9bce2e3cbe2cf31672eb1c0f94fcc18cd05522e82b8c34ae65a6b538e0561720' }
)
$archive=$null
try{
    foreach($f in $files){
        if(Test-Path -LiteralPath $f.Path){Confirm-Asset $f.Path $f;continue}
        if(!$archive){
            if(!$SdkZip){throw 'Provide the official Social SDK ZIP with -SdkZip on the first build.'}
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $archive=[IO.Compression.ZipFile]::OpenRead((Get-Item -LiteralPath $SdkZip).FullName)
        }
        $matches=@($archive.Entries|Where-Object {$_.FullName -cmatch $f.Name -and $_.Length -eq $f.Length})
        if($matches.Count -ne 1){throw 'Expected one pinned Social SDK v1.11.25595 x64 Windows SDK entry.'}
        $tmp=$f.Path+'.'+[guid]::NewGuid().ToString('N')+'.tmp'
        try{
            [IO.Compression.ZipFileExtensions]::ExtractToFile($matches[0],$tmp,$false)
            Confirm-Asset $tmp $f
            [IO.File]::Move($tmp,$f.Path)
        }finally{
            if(Test-Path -LiteralPath $tmp){Remove-Item -LiteralPath $tmp -ErrorAction SilentlyContinue}
        }
    }
}finally{if($archive){$archive.Dispose()}}
$runtime=Join-Path $stage 'discord_partner_sdk.dll'
[IO.File]::Copy($files[1].Path,$runtime,$false)
Confirm-Asset $runtime $files[1]
$sig=Get-AuthenticodeSignature -LiteralPath $runtime
if($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notmatch 'CN=Discord Inc\.'){
    throw 'The Discord SDK must have a valid Discord Inc. Authenticode signature.'
}
$exportFile=Join-Path $root 'native\bridge.def'
$bridge=Join-Path $stage 'MyActivityBridge.dll'
$sources=@((Join-Path $root 'native\discord-sdk.c'),(Join-Path $root 'native\power.c'))
$old=@{}
foreach($key in @('PATH','INCLUDE','LIB','RUSTFLAGS','MYACTIVITY_PACKAGE_DIR','ZIG_GLOBAL_CACHE_DIR','ZIG_LOCAL_CACHE_DIR')){$old[$key]=[Environment]::GetEnvironmentVariable($key)}
Push-Location -LiteralPath $root
try {
    if(!$env:LIB -or !$env:INCLUDE -or !(Get-Command cl.exe -ErrorAction SilentlyContinue)){
        $program86=[Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
        $where=Join-Path $program86 'Microsoft Visual Studio\Installer\vswhere.exe'
        if(!(Test-Path -LiteralPath $where)){throw 'Use Visual Studio Build Tools with Desktop development with C++.'}
        $suite=&$where -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if(!$suite){throw 'Install Visual Studio Build Tools with Desktop development with C++.'}
        $vc=Get-ChildItem -LiteralPath (Join-Path $suite 'VC\Tools\MSVC') -Directory | Sort-Object Name -Descending | Select-Object -First 1
        $kitRoot=Join-Path $program86 'Windows Kits\10'
        $kit=Get-ChildItem -LiteralPath (Join-Path $kitRoot 'Lib') -Directory | Sort-Object Name -Descending | Select-Object -First 1
        $headers=Join-Path (Join-Path $kitRoot 'Include') $kit.Name
        $env:PATH=(Join-Path $vc.FullName 'bin\Hostx64\x64')+';'+$env:PATH
        $env:INCLUDE=((Join-Path $vc.FullName 'include'),(Join-Path $headers 'ucrt'),(Join-Path $headers 'shared'),(Join-Path $headers 'um')) -join ';'
        $env:LIB=((Join-Path $vc.FullName 'lib\x64'),(Join-Path $kit.FullName 'um\x64'),(Join-Path $kit.FullName 'ucrt\x64')) -join ';'
    }
    if($zigExe){
        $env:ZIG_GLOBAL_CACHE_DIR=Join-Path $private 'zig-global'
        $env:ZIG_LOCAL_CACHE_DIR=Join-Path $private 'zig-local'
        &$zigExe cc -target x86_64-windows-gnu -std=gnu11 -O2 -shared -s -fno-stack-protector ('-I'+$include) @sources $exportFile -o $bridge
        if($LASTEXITCODE){throw 'The native Discord bridge did not compile.'}
    }else{
        Push-Location -LiteralPath $stage
        try{
            &cl.exe /nologo /TC /std:clatest /utf-8 /O2 /MT /LD /W4 ('/I'+$include) @sources /link ("/DEF:$exportFile") ("/OUT:$bridge") /MACHINE:X64 /INCREMENTAL:NO /OPT:REF
            if($LASTEXITCODE){throw 'The native Discord bridge did not compile.'}
        }finally{Pop-Location}
    }
    $env:RUSTFLAGS='-C target-feature=+crt-static'
    $env:MYACTIVITY_PACKAGE_DIR=$stage
    $argsCargo=@('build','--release','--locked','--target','x86_64-pc-windows-msvc')
    if($Offline){$argsCargo+='--offline'}
    &cargo @argsCargo
    if($LASTEXITCODE){throw 'The Rust executable did not compile.'}
    $src=Join-Path $root 'target\x86_64-pc-windows-msvc\release\myactivity.exe'
    [IO.File]::Copy($src,$dest,$false)
    Get-FileHash -LiteralPath $dest -Algorithm SHA256 | Format-List
}finally{
    Pop-Location
    foreach($key in $old.Keys){[Environment]::SetEnvironmentVariable($key,$old[$key])}
}
