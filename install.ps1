# Installs europenny for the current user on Windows. No admin rights needed.
#   irm https://raw.githubusercontent.com/pmb0ss/europenny/main/install.ps1 | iex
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
    $repo = 'https://github.com/pmb0ss/europenny'
    $target = 'x86_64-pc-windows-msvc'
    $base = if ($env:EUROPENNY_BASE_URL) { $env:EUROPENNY_BASE_URL } else { "$repo/releases/latest/download" }
    $dir = if ($env:EUROPENNY_INSTALL_DIR) { $env:EUROPENNY_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\europenny' }

    # A 32-bit PowerShell names the real processor in the second variable.
    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    if ($arch -ne 'AMD64' -and $arch -ne 'ARM64') {
        throw "europenny install: there is no ready-made program for Windows on $arch. Build it instead (needs Rust and a C compiler): cargo install --locked --git $repo europenny-cli"
    }

    function Get-ReleaseFile([string]$Name, [string]$To) {
        if ($base -match '^https?://') {
            [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
            Invoke-WebRequest -UseBasicParsing -Uri "$base/$Name" -OutFile $To
        } else {
            Copy-Item -LiteralPath (Join-Path $base $Name) -Destination $To
        }
    }

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ('europenny-install-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmp | Out-Null
    try {
        $sums = Join-Path $tmp 'SHA256SUMS'
        Get-ReleaseFile 'SHA256SUMS' $sums
        # The one archive for this system, by the name the release gives it.
        $found = Get-Content -LiteralPath $sums |
            Where-Object { $_ -match "^([0-9a-f]{64}) [ *](europenny-v[0-9A-Za-z.+-]+-$target)\.zip$" } |
            Select-Object -First 1
        if (-not $found) { throw "europenny install: the release at $base has no archive for $target" }
        $null = $found -match "^([0-9a-f]{64}) [ *](europenny-v[0-9A-Za-z.+-]+-$target)\.zip$"
        $want = $Matches[1]
        $name = $Matches[2]
        Write-Host "Getting $name.zip"
        $zip = Join-Path $tmp 'archive.zip'
        Get-ReleaseFile "$name.zip" $zip
        if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $want) {
            throw "europenny install: $name.zip does not have the checksum SHA256SUMS names; nothing was installed"
        }
        $out = Join-Path $tmp 'out'
        Expand-Archive -LiteralPath $zip -DestinationPath $out
        $program = Join-Path $out "$name\europenny.exe"
        if (-not (Test-Path -LiteralPath $program -PathType Leaf)) {
            throw "europenny install: $name.zip does not hold the program"
        }

        $entries = @($env:Path -split ';') + @([Environment]::GetEnvironmentVariable('Path', 'User') -split ';')
        $onPath = @($entries | Where-Object { $_ -and $_.TrimEnd('\') -eq $dir.TrimEnd('\') }).Count -gt 0
        if ($env:EUROPENNY_DRY_RUN) {
            Write-Host "Dry run: the checksum is right; would put europenny.exe into $dir. Nothing was installed."
            if (-not $onPath) { Write-Host "Dry run: would add $dir to your PATH." }
            return
        }

        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        $exe = Join-Path $dir 'europenny.exe'
        try {
            Copy-Item -LiteralPath $program -Destination $exe -Force
        } catch {
            throw "europenny install: $exe cannot be replaced ($($_.Exception.Message)). Close Claude Code, which runs it, and try again."
        }
        Write-Host "Installed $exe"
        $version = try { & $exe --version } catch { $null }
        if ($version) {
            Write-Host $version
        } else {
            Write-Host "It did not start. It may need the Microsoft Visual C++ Redistributable (x64): https://aka.ms/vs/17/release/vc_redist.x64.exe"
        }
        if (-not $onPath) {
            Add-EuropennyUserPath $dir
            $env:Path = $env:Path.TrimEnd(';') + ';' + $dir
            Write-Host "Added $dir to your PATH. Programs that are open now, Claude Code included, see it after a restart."
        }
        Write-Host 'Next, with a folder of your choice for your papers:'
        Write-Host '  claude plugin install europenny --marketplace pmb0ss/europenny --config data_dir="$HOME\papers"'
    } finally {
        Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Install-Europenny
