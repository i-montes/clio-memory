# clio-memory installer for Windows, the twin of install.sh: downloads the prebuilt binary, checks
# it, puts it in place and hands over to `clio-memory setup --from-installer`. The binary or
# nothing: it is verified before it touches the destination.
#
#   [Net.ServicePointManager]::SecurityProtocol = 'Tls12'; irm https://github.com/i-montes/clio-memory/releases/latest/download/install.ps1 | iex
#   (Windows PowerShell 5.1 may still speak TLS 1.0, which GitHub cuts off; the rest uses curl.exe)
#   & ([scriptblock]::Create((irm .../install.ps1))) --agents codex   # arguments go to `setup`
#
# Environment (the same as install.sh):
#   CLIO_MEMORY_VERSION=vX.Y.Z        pin a version (default: the latest release)
#   CLIO_MEMORY_BIN_DIR               where the binary goes (default: %USERPROFILE%\.local\bin)
#   CLIO_MEMORY_DOWNLOAD_URL          releases base URL (default: the GitHub releases of the repo)
#   CLIO_MEMORY_SKIP_ATTESTATION=1    do not try `gh attestation verify`
#   CLIO_MEMORY_HAND_OVER=0           install only, do not run setup (for the release smoke test)
#
# Works in Windows PowerShell 5.1 and PowerShell 7. The file is ASCII only: `irm` may decode a
# GitHub download as Latin-1, so accents and symbols are built from their code points.
# Everything runs inside one script block: under `irm | iex` nothing leaks into the session, a cut
# download does not parse, and nothing calls `exit` (it would close the person's window); a
# failure leaves $LASTEXITCODE at 1.
& {
    $ErrorActionPreference = 'Continue'
    $REPO = 'i-montes/clio-memory'
    $ASSET = 'clio-memory-x86_64-pc-windows-msvc.exe'
    $setupArgs = @($args)

    $ta = [char]0xE1; $ti = [char]0xED; $to = [char]0xF3
    $cross = [char]0x2716; $diamond = [char]0x25C7; $check = [char]0x2713; $dot = [char]0xB7
    $lq = [char]0xAB; $rq = [char]0xBB; $corner = [char]0x250C
    $color = -not $env:NO_COLOR
    $stop = 'clio-memory: install stopped'
    $nothing = "no se instal${to} nada."

    # A whole line in one color.
    function Paint([string]$text, [string]$fg) {
        if ($color) { Write-Host $text -ForegroundColor $fg } else { Write-Host $text }
    }
    # A line whose mark alone is colored.
    function Mark([string]$mark, [string]$fg, [string]$text) {
        if ($color) { Write-Host $mark -ForegroundColor $fg -NoNewline; Write-Host "  $text" }
        else { Write-Host "$mark  $text" }
    }
    # Says why it stops (and what else there is to say), then stops.
    function Fail([string]$text, [string[]]$more = @()) {
        Mark $cross Red $text
        foreach ($m in $more) { Write-Host $m }
        throw $stop
    }
    function Sha([string]$path) { (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash.ToLower() }

    $base = 'https://github.com/' + $REPO + '/releases'
    if ($env:CLIO_MEMORY_DOWNLOAD_URL) { $base = $env:CLIO_MEMORY_DOWNLOAD_URL.TrimEnd('/') }
    if ($env:CLIO_MEMORY_VERSION) { $url = "$base/download/$($env:CLIO_MEMORY_VERSION)" }
    else { $url = "$base/latest/download" }
    $binDir = Join-Path $env:USERPROFILE '.local\bin'
    if ($env:CLIO_MEMORY_BIN_DIR) { $binDir = $env:CLIO_MEMORY_BIN_DIR }
    # .NET resolves relative paths against the process's folder, not PowerShell's.
    $binDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($binDir)
    $bin = Join-Path $binDir 'clio-memory.exe'
    $tmp = $null
    $stage = $null

    try {
        Paint "$corner  Clio memory $dot instalador" Yellow

        # A 32-bit PowerShell on 64-bit Windows says the real machine in PROCESSOR_ARCHITEW6432.
        $arch = $env:PROCESSOR_ARCHITECTURE
        if ($env:PROCESSOR_ARCHITEW6432) { $arch = $env:PROCESSOR_ARCHITEW6432 }
        if ($arch -ne 'AMD64') {
            Fail "No hay binario para esta m${ta}quina $dot Windows $arch" @(
                '   Hay para: Windows x86_64 (y, con install.sh, Linux x86_64, Linux aarch64, macOS arm64, macOS x86_64).',
                "   No se instal${to} nada.")
        }
        if (-not (Get-Command curl.exe -ErrorAction SilentlyContinue)) {
            Fail "No hay curl.exe para bajar el binario (viene con Windows 10 1803 o m${ta}s nuevo): $nothing"
        }

        # The sums and the binary of the same release. Over https, a redirect may not leave https
        # (`file://`, for the release smoke test, has none).
        $tmp = Join-Path ([IO.Path]::GetTempPath()) ('clio-memory-' + [guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $tmp -ErrorAction Stop | Out-Null
        $redir = @()
        if ($url -like 'https://*') { $redir = @('--proto-redir', '=https') }
        foreach ($file in @('SHA256SUMS', $ASSET)) {
            & curl.exe -fsSL --retry 3 @redir -o (Join-Path $tmp $file) "$url/$file"
            if ($LASTEXITCODE -ne 0) { Fail "No se pudo bajar $url/${file}: $nothing" }
        }

        # The downloaded binary must be the one `SHA256SUMS` lists for it.
        $want = $null
        foreach ($line in Get-Content -LiteralPath (Join-Path $tmp 'SHA256SUMS')) {
            $f = -split $line
            if ($f.Count -ge 2 -and $f[1].TrimStart('*') -eq $ASSET) { $want = $f[0].ToLower(); break }
        }
        if (-not $want) { Fail "$ASSET no est${ta} en SHA256SUMS: $nothing" }
        $have = Sha (Join-Path $tmp $ASSET)
        if ($have -ne $want) { Fail "La suma sha256 no coincide: $nothing" }
        Mark $diamond Yellow "clio-memory $ASSET $dot sha256 $check"

        # With a signed-in `gh` that has `gh attestation` (2.49 or newer), a binary whose provenance
        # does not verify stops the install, with what `gh` said under it.
        if (-not $env:CLIO_MEMORY_SKIP_ATTESTATION) {
            $signed = $false
            if (Get-Command gh -ErrorAction SilentlyContinue) {
                & gh auth status *> $null
                $signed = $LASTEXITCODE -eq 0
            }
            if (-not $signed) {
                Paint "$dot sin verificaci${to}n de atestaci${to}n (gh no est${ta} o no tiene sesi${to}n)" DarkGray
            } else {
                & gh attestation verify --help *> $null
                if ($LASTEXITCODE -ne 0) {
                    Paint "$dot sin verificaci${to}n de atestaci${to}n (este gh no tiene ${lq}gh attestation${rq}: hace falta gh 2.49 o m${ta}s nuevo)" DarkGray
                } else {
                    $why = & gh attestation verify (Join-Path $tmp $ASSET) --repo $REPO 2>&1 |
                        Where-Object { $_ -is [Management.Automation.ErrorRecord] } |
                        ForEach-Object { "   $_" }
                    if ($LASTEXITCODE -ne 0) {
                        Fail "No se pudo verificar la atestaci${to}n de GitHub de este binario: $nothing" (@($why) + @(
                            "   Si fue la red, vuelve a correr la l${ti}nea; CLIO_MEMORY_SKIP_ATTESTATION=1 instala sin esta verificaci${to}n."))
                    }
                    Mark $diamond Yellow "atestaci${to}n de GitHub $check"
                }
            }
        }

        # Same sum: nothing to do. Otherwise it is staged next to the destination and swapped in, so
        # the destination is always either the old binary or the new one. A running binary cannot be
        # replaced on Windows but can be renamed: it becomes clio-memory.old.exe, removed next time.
        $old = Join-Path $binDir 'clio-memory.old.exe'
        Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
        if ((Test-Path -LiteralPath $bin -PathType Leaf) -and (Sha $bin) -eq $have) {
            Mark $diamond Yellow "clio-memory ya estaba instalado $dot $bin"
        } else {
            New-Item -ItemType Directory -Force -Path $binDir -ErrorAction Stop | Out-Null
            $stage = Join-Path $binDir ".clio-memory.$PID.exe"
            Copy-Item -LiteralPath (Join-Path $tmp $ASSET) -Destination $stage -ErrorAction Stop
            if (Test-Path -LiteralPath $bin) {
                # [NullString]: a plain $null reaches .NET as "" and Replace would refuse it.
                try { [IO.File]::Replace($stage, $bin, [NullString]::Value) }
                catch {
                    try { Rename-Item -LiteralPath $bin -NewName 'clio-memory.old.exe' -ErrorAction Stop }
                    catch { Fail "No se pudo reemplazar $bin (otra copia vieja sigue corriendo: cierra los agentes y vuelve a correr la l${ti}nea): $nothing" }
                    [IO.File]::Move($stage, $bin)
                    Paint "$dot el que corr${ti}a qued${to} como clio-memory.old.exe; se borra en la pr${to}xima instalaci${to}n" DarkGray
                }
            } else {
                [IO.File]::Move($stage, $bin)
            }
            $stage = $null
            Mark $diamond Yellow "instalado en $bin"
        }

        # The folder goes in the user's PATH (not the machine's), kept unexpanded as Windows keeps it.
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        try {
            $parts = @([string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames') -split ';' | Where-Object { $_ })
            $there = $parts | Where-Object { [Environment]::ExpandEnvironmentVariables($_).TrimEnd('\') -eq $binDir.TrimEnd('\') }
            if (-not $there) {
                $key.SetValue('Path', (($parts + $binDir) -join ';'), 'ExpandString')
                # Setting a user variable through .NET tells Explorer to reread the environment.
                [Environment]::SetEnvironmentVariable('CLIO_MEMORY_PATH_CHANGED', '1', 'User')
                [Environment]::SetEnvironmentVariable('CLIO_MEMORY_PATH_CHANGED', $null, 'User')
                Mark $diamond Yellow "$binDir agregado a tu PATH (el de tu usuario): las terminales nuevas lo ven"
            }
        } finally { $key.Close() }
        if (-not (($env:Path -split ';') -contains $binDir)) { $env:Path = "$binDir;$env:Path" }

        Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
        $tmp = $null
        if ($env:CLIO_MEMORY_HAND_OVER -eq '0') {
            $global:LASTEXITCODE = 0
            return
        }
        # Without a keyboard to answer, `setup` runs without questions.
        $setupArgs = @('setup', '--from-installer') + $setupArgs
        if ([Console]::IsInputRedirected -or -not [Environment]::UserInteractive) { $setupArgs += '--yes' }
        & $bin @setupArgs
    } catch {
        if ("$_" -ne $stop) { Mark $cross Red "$_" }
        $global:LASTEXITCODE = 1
    } finally {
        if ($stage) { Remove-Item -LiteralPath $stage -Force -ErrorAction SilentlyContinue }
        if ($tmp) { Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue }
    }
} @args
