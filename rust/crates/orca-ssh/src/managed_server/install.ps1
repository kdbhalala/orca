$ErrorActionPreference='Stop'
try {
    Set-Location -LiteralPath $root
    $lock=[IO.File]::Open("$root/update.lock",'OpenOrCreate','ReadWrite','None')
    $stage="$root/$file.exe"
    $marker="$root/$file.active"
    try {
        zstd.exe -dq "$root/$file" -o $stage
        if ($LASTEXITCODE -ne 0) {throw 'decompression failed'}
        if ((Get-FileHash -LiteralPath $stage -Algorithm SHA256).Hash -ne $hash) {throw 'digest mismatch'}
        $probe="$root/$file.probe"
        $ready="$root/$file.ready"
        $argsList=@('serve','--data-dir',('"'+$probe+'"'),'--no-pairing','--port','0','--json')
        $p=Start-Process -FilePath $stage -ArgumentList $argsList -NoNewWindow -RedirectStandardOutput $ready -PassThru
        try {
            for ($i=0; $i -lt 100; $i++) {
                if ($p.HasExited) {throw 'candidate exited'}
                if (Select-String -LiteralPath $ready -SimpleMatch 'orca_server_ready' -Quiet) {break}
                Start-Sleep -Milliseconds 100
            }
            if ($i -eq 100) {throw 'candidate timed out'}
        } finally {
            if (!$p.HasExited) {$p.Kill()}
            $p.WaitForExit()
            [IO.File]::Delete($ready)
            if ([IO.Directory]::Exists($probe)) {[IO.Directory]::Delete($probe,$true)}
        }
        $slot="$root/orcad-$hash.exe"
        if ([IO.File]::Exists($slot)) {
            if ((Get-FileHash -LiteralPath $slot).Hash -ne $hash) {throw 'invalid slot'}
        } else {[IO.File]::Move($stage,$slot)}
        [IO.File]::WriteAllText($marker,$hash)
        if ($live) {
            & "$root/handover-v75.exe" $slot
            if ($LASTEXITCODE -ne 0) {throw 'handover failed'}
        }
        $active="$root/active"
        if ([IO.File]::Exists($active)) {[IO.File]::Replace($marker,$active,$null)}
        else {[IO.File]::Move($marker,$active)}
    } finally {
        $lock.Dispose()
        [IO.File]::Delete($stage)
        [IO.File]::Delete($marker)
    }
} catch {exit 1}
exit 0
