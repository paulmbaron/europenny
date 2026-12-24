# Installs europenny for the current user on Windows. No admin rights needed.
#   irm https://raw.githubusercontent.com/paulmbaron/europenny/main/install.ps1 | iex
# Downloads the archive of the latest release, checks it against SHA256SUMS, puts
# the program into %LOCALAPPDATA%\Programs\europenny and adds that folder to the
# user's PATH when it is missing there.
# Set before running, as they are read from the environment:
#   EUROPENNY_DRY_RUN=1    download and check, install nothing, leave PATH alone
#   EUROPENNY_INSTALL_DIR  another folder for the program
#   EUROPENNY_BASE_URL     where the release files are: a URL or a local folder

# Adds a folder to the user's PATH. A test defines its own before running this.
if (-not (Get-Command Add-EuropennyUserPath -CommandType Function -ErrorAction SilentlyContinue)) {
    function Add-EuropennyUserPath([string]$Dir) {
        # Through the registry, so that entries like %USERPROFILE%\bin stay as written.
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        try {
            $old = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
            $new = if ($old.Trim(';')) { $old.TrimEnd(';') + ';' + $Dir } else { $Dir }
            $key.SetValue('Path', $new, 'ExpandString')
        } finally {
            $key.Close()
        }
        # Tells running programs that the environment changed; the name does not exist.
        [Environment]::SetEnvironmentVariable('EUROPENNY_INSTALL_NOTICE', $null, 'User')
    }
}

function Install-Europenny {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $repo = 'https://github.com/paulmbaron/europenny'
    $target = 'x86_64-pc-windows-msvc'
    $base = if ($env:EUROPENNY_BASE_URL) { $env:EUROPENNY_BASE_URL } else { "$repo/releases/latest/download" }
    $dir = if ($env:EUROPENNY_INSTALL_DIR) { $env:EUROPENNY_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\europenny' }

    # A relative one counts from where the shell is; .NET would take another.
    $dir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($dir)

    $build = "Build it instead (needs Rust and a C compiler): cargo install --locked --git $repo europenny-cli"

    # A 32-bit PowerShell names the real processor in the second variable.
    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    if ($arch -ne 'AMD64' -and $arch -ne 'ARM64') {
        throw "europenny install: there is no ready-made program for Windows on $arch. $build"
    }

    function Get-ReleaseFile([string]$Name, [string]$To) {
        try {
            if ($base -match '^https?://') {
                [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
                Invoke-WebRequest -UseBasicParsing -Uri "$base/$Name" -OutFile $To
            } else {
                Copy-Item -LiteralPath (Join-Path $base $Name) -Destination $To
            }
        } catch {
            throw "europenny install: could not get $Name from $base ($($_.Exception.Message)); there may be no release yet. $build"
        }
    }

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ('europenny-install-' + [Guid]::NewGuid().ToString('N'))
    $new = $null
    New-Item -ItemType Directory -Path $tmp | Out-Null
    try {
        $sums = Join-Path $tmp 'SHA256SUMS'
        Get-ReleaseFile 'SHA256SUMS' $sums
        # The one archive for this system, by the name the release gives it.
        $found = Get-Content -LiteralPath $sums |
            Where-Object { $_ -match "^([0-9a-f]{64}) [ *](europenny-v[0-9A-Za-z.+-]+-$target)\.zip$" } |
            Select-Object -First 1
        if (-not $found) { throw "europenny install: the release at $base has no archive for $target. $build" }
        $null = $found -match "^([0-9a-f]{64}) [ *](europenny-v[0-9A-Za-z.+-]+-$target)\.zip$"
        $want = $Matches[1]
        $name = $Matches[2]
        Write-Host "Getting $name.zip"
        $zip = Join-Path $tmp 'archive.zip'
        Get-ReleaseFile "$name.zip" $zip
        # .NET here and for the archive: in Windows PowerShell started from
        # PowerShell 7, Get-FileHash and Expand-Archive can be missing or broken.
        $sha = [Security.Cryptography.SHA256]::Create()
        $stream = [IO.File]::OpenRead($zip)
        try { $got = [BitConverter]::ToString($sha.ComputeHash($stream)) -replace '-' } finally { $stream.Close(); $sha.Dispose() }
        if ($got -ne $want) {
            throw "europenny install: $name.zip does not have the checksum SHA256SUMS names; nothing was installed"
        }
        $out = Join-Path $tmp 'out'
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::ExtractToDirectory($zip, $out)
        $program = Join-Path $out "$name\europenny.exe"
        if (-not (Test-Path -LiteralPath $program -PathType Leaf)) {
            throw "europenny install: $name.zip does not hold the program"
        }

        # What a new terminal gets: the PATH of the user and of the machine.
        $entries = foreach ($scope in 'User', 'Machine') { [Environment]::GetEnvironmentVariable('Path', $scope) -split ';' }
        $onPath = @($entries | Where-Object { $_ -and $_.TrimEnd('\') -eq $dir.TrimEnd('\') }).Count -gt 0
        if ($env:EUROPENNY_DRY_RUN) {
            Write-Host "Dry run: the checksum is right; would put europenny.exe into $dir. Nothing was installed."
            if (-not $onPath) { Write-Host "Dry run: would add $dir to your PATH." }
            return
        }

        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        $exe = Join-Path $dir 'europenny.exe'
        # Started once beside its place, then renamed into it: a program that
        # does not run, or cannot take the place, replaces nothing.
        $new = Join-Path $dir ('europenny.new-' + [Guid]::NewGuid().ToString('N') + '.exe')
        Copy-Item -LiteralPath $program -Destination $new
        $version = try { & $new --version } catch { $null }
        if (-not $version -or $LASTEXITCODE -ne 0) {
            throw "europenny install: the program does not start here; what was installed before is unchanged. It may need the Microsoft Visual C++ Redistributable (x64): https://aka.ms/vs/17/release/vc_redist.x64.exe - or: $build"
        }
        # What an earlier upgrade could not remove while it ran: only names this
        # script makes, never a backup somebody put here.
        Get-ChildItem -LiteralPath $dir -File | Where-Object { $_.Name -cmatch '^europenny\.old-[0-9a-f]{32}\.exe$' } | Remove-Item -Force -ErrorAction SilentlyContinue
        $old = Join-Path $dir ('europenny.old-' + [Guid]::NewGuid().ToString('N') + '.exe')
        try {
            if (Test-Path -LiteralPath $exe) {
                [IO.File]::Replace($new, $exe, $old)
            } else {
                [IO.File]::Move($new, $exe)
            }
        } catch {
            if (-not (Test-Path -LiteralPath $exe) -and (Test-Path -LiteralPath $old)) { [IO.File]::Move($old, $exe) }
            throw "europenny install: $exe cannot be replaced ($($_.Exception.Message)). Close Claude Code, which runs it, and try again."
        }
        Write-Host "Installed $exe"
        Write-Host $version
        Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $old) {
            Write-Host "The old program still runs; restart Claude Code to use the new one. The next install removes $old"
        }
        if (-not $onPath) {
            Add-EuropennyUserPath $dir
            $env:Path = $env:Path.TrimEnd(';') + ';' + $dir
            Write-Host "Added $dir to your PATH. Programs that are open now, Claude Code included, see it after a restart."
        }
        Write-Host 'Next, with a folder of your choice for your papers:'
        Write-Host '  claude plugin install europenny --marketplace paulmbaron/europenny --config data_dir="$HOME\papers"'
    } finally {
        Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
        if ($new) { Remove-Item -LiteralPath $new -Force -ErrorAction SilentlyContinue }
    }
}

Install-Europenny
