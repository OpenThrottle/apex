# Install otd, ot and ot-mcp on Windows from an OpenThrottle release.
#
#   irm https://github.com/OpenThrottle/apex/releases/latest/download/install.ps1 | iex
#   & ([scriptblock]::Create((irm .../install.ps1))) --nightly
#
# Options (as install.sh's):
#   --nightly        the newest release of all; the default is the newest Stable one
#   --prefix <dir>   install into <dir>\bin instead of %LOCALAPPDATA%\OpenThrottle\bin
#   --uninstall      remove what an install into the same prefix put there
#
# No release has a Windows build yet, so this refuses until the Windows port publishes one.
# OT_INSTALL_RELEASE_DIR and OT_INSTALL_PUBLIC_KEY are for tests, as in install.sh.
#
# It ends with `throw`, never `exit`: under `iex`, `exit` would close the user's shell.

& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol =
        [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $repo = 'OpenThrottle/apex'
    # keys/update.pub, which the in-app updater also compiles in.
    $publicKey = 'U0zy7nhTGDShtyZn6zclPMyCCrJaeQISszWevbM0jd0xh4YMwvUZUQ2D'
    # otdw runs otd with no window, at sign-in.
    $binaries = 'otd.exe', 'otdw.exe', 'ot.exe', 'ot-mcp.exe'

    $nightly = $false
    $remove = $false
    $prefix = $null
    $options = @($args)
    for ($i = 0; $i -lt $options.Count; $i++) {
        switch -Regex ($options[$i]) {
            '^--?nightly$' { $nightly = $true; break }
            '^--?uninstall$' { $remove = $true; break }
            '^--?prefix$' {
                $i++
                if ($i -ge $options.Count) { throw '--prefix needs a folder' }
                $prefix = $options[$i]
                break
            }
            default { throw "unknown option: $($options[$i]) (--nightly, --prefix <dir>, --uninstall)" }
        }
    }

    if (-not $prefix) {
        $principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
        if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
            throw 'not installing as administrator; run as yourself, or give --prefix'
        }
        $prefix = Join-Path $env:LOCALAPPDATA 'OpenThrottle'
    }
    $prefix = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($prefix)
    $binDir = Join-Path $prefix 'bin'
    $manifest = Join-Path $prefix 'install-files'
    $dataDir = Join-Path $env:USERPROFILE '.openthrottle\apex'
    $marker = Join-Path $dataDir 'install-method'

    # The user PATH as the registry holds it, so %VARS% in other entries survive the edit.
    function Set-UserPath([bool]$present) {
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        $current = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
        $entries = @($current -split ';' | Where-Object { $_ -and $_.TrimEnd('\') -ne $binDir })
        if ($present) { $entries += $binDir }
        $key.SetValue('Path', ($entries -join ';'), 'ExpandString')
        $key.Close()
        # Setting any variable this way tells running programs that the environment changed.
        [Environment]::SetEnvironmentVariable('OT_PATH_CHANGED', $null, 'User')
    }

    if ($remove) {
        if (-not (Test-Path $manifest)) {
            Write-Host "nothing to remove: this script installed nothing in $prefix"
            return
        }
        # Running files cannot be removed, and the sign-in entry would start one that is gone.
        $ot = Join-Path $binDir 'ot.exe'
        if (Test-Path $ot) {
            $ErrorActionPreference = 'Continue'
            & $ot service uninstall *> $null
            & $ot daemon stop *> $null
            $ErrorActionPreference = 'Stop'
        }
        foreach ($name in $binaries) {
            $path = Join-Path $binDir $name
            if (Test-Path $path) { Remove-Item -Force $path }
        }
        Remove-Item -Force $manifest
        if (Test-Path $marker) { Remove-Item -Force $marker }
        Set-UserPath $false
        Write-Host "removed otd, otdw, ot and ot-mcp from $binDir; your data stays in $dataDir"
        return
    }

    function Get-ReleaseFile([string]$name, [string]$to) {
        if ($env:OT_INSTALL_RELEASE_DIR) {
            Copy-Item (Join-Path $env:OT_INSTALL_RELEASE_DIR $name) $to
        }
        else {
            Invoke-WebRequest -UseBasicParsing "https://github.com/$repo/releases/download/$name" -OutFile $to
        }
    }

    if ($env:OT_INSTALL_RELEASE_DIR) {
        $releases = Get-Content -Raw (Join-Path $env:OT_INSTALL_RELEASE_DIR 'releases.json') | ConvertFrom-Json
    }
    else {
        $releases = Invoke-RestMethod "https://api.github.com/repos/$repo/releases?per_page=100"
    }
    $release = @($releases) | ForEach-Object { $_ } |
        Where-Object { -not $_.draft -and ($nightly -or -not $_.prerelease) -and $_.tag_name -match '^v\d+\.\d+\.\d+$' } |
        Sort-Object { [version]$_.tag_name.Substring(1) } |
        Select-Object -Last 1
    if (-not $release) { throw 'no release was found on this track' }
    $tag = $release.tag_name
    $version = $tag.Substring(1)
    $arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'arm64' } else { 'x86_64' }
    $tarball = "ot-cli-$version-windows-$arch.tar.gz"

    $work = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
    New-Item -ItemType Directory $work | Out-Null
    try {
        $sums = Join-Path $work 'SHA256SUMS'
        Get-ReleaseFile "$tag/SHA256SUMS" $sums
        $expected = Get-Content $sums |
            ForEach-Object { $hash, $name = $_ -split '\s+', 2; if ($name.TrimStart('*') -eq $tarball) { $hash } } |
            Select-Object -First 1
        if (-not $expected) {
            throw "OpenThrottle has no Windows build yet ($tag has no $tarball). Nothing was installed."
        }

        $minisign = Get-Command minisign -ErrorAction SilentlyContinue
        # The release key is SLH-DSA, which minisign before 2.0 cannot read.
        if ($minisign -and ((cmd /c 'minisign -h 2>&1') -match 'SLH-DSA')) {
            $key = $publicKey
            if ($env:OT_INSTALL_RELEASE_DIR -and $env:OT_INSTALL_PUBLIC_KEY) { $key = $env:OT_INSTALL_PUBLIC_KEY }
            Get-ReleaseFile "$tag/SHA256SUMS.sig" "$sums.sig"
            & $minisign.Source -V -q -P $key -m $sums -x "$sums.sig" | Out-Null
            if ($LASTEXITCODE -ne 0) { throw 'the signature on SHA256SUMS is wrong; nothing was installed' }
            Write-Host 'signature verified'
        }
        else {
            Write-Host 'no minisign that can read the release signature: checking the checksum only'
        }

        $archive = Join-Path $work $tarball
        Get-ReleaseFile "$tag/$tarball" $archive
        if ((Get-FileHash -Algorithm SHA256 $archive).Hash -ne $expected) {
            throw "$tarball does not match its checksum; nothing was installed"
        }
        $unpacked = Join-Path $work 'unpacked'
        New-Item -ItemType Directory $unpacked | Out-Null
        tar -xzf $archive -C $unpacked $binaries
        if ($LASTEXITCODE -ne 0) { throw "$tarball does not hold $($binaries -join ', ')" }

        New-Item -ItemType Directory -Force $binDir, $dataDir | Out-Null
        foreach ($name in $binaries) {
            Copy-Item -Force (Join-Path $unpacked $name) (Join-Path $binDir $name)
        }
        Set-Content $manifest ($binaries | ForEach-Object { Join-Path $binDir $_ })
        # No byte-order mark: otd compares the marker's text.
        [IO.File]::WriteAllText($marker, "script`n")
        Set-UserPath $true
    }
    finally {
        Remove-Item -Recurse -Force $work
    }

    Write-Host "installed OpenThrottle $version in $binDir (open a new terminal to get it on PATH)"
    Write-Host 'next:'
    # `ot service` is not in every release, and its error text must not stop the script.
    $ErrorActionPreference = 'Continue'
    & (Join-Path $binDir 'ot.exe') service --help *> $null
    if ($LASTEXITCODE -eq 0) { Write-Host '  ot service install   # start otd at login' }
    else { Write-Host '  ot daemon start      # start otd' }
    Write-Host '  ot doctor            # check it and your agent CLIs'
} @args
