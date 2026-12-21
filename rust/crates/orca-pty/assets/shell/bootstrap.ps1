if ($env:ORCA_OPENCODE_CONFIG_DIR) { $env:OPENCODE_CONFIG_DIR = $env:ORCA_OPENCODE_CONFIG_DIR }
if ($env:ORCA_DATA_ACCOUNT_DATA_HOME) {
$env:XDG_DATA_HOME = $env:ORCA_DATA_ACCOUNT_DATA_HOME
$env:XDG_STATE_HOME = $env:ORCA_DATA_ACCOUNT_STATE_HOME
if ($env:ORCA_DATA_ACCOUNT_PROVIDER -eq 'opencode') {
$env:OPENCODE_AUTH_CONTENT = ''
$env:OPENCODE_DB = 'opencode.db'
}
}
if ($env:ORCA_MIMOCODE_CONFIG_DIR) { $env:MIMOCODE_CONFIG_DIR = $env:ORCA_MIMOCODE_CONFIG_DIR }
if ($env:ORCA_CODEX_HOME) { $env:CODEX_HOME = $env:ORCA_CODEX_HOME }

if ($ExecutionContext.SessionState.LanguageMode -eq "FullLanguage" -and
((-not (Test-Path variable:global:__OrcaOsc133State)) -or
$null -eq $Global:__OrcaOsc133State.OriginalPrompt)) {

try {
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new()
[Console]::InputEncoding = [System.Text.UTF8Encoding]::new()
$OutputEncoding = [Console]::OutputEncoding
} catch { Write-Error $_ -ErrorAction Continue }

function Global:__OrcaOmpShouldSkipExtension {
param([string]$Name)
$skip = @("help", "--help", "-h", "--version", "-v") + @('__complete', 'acp', 'agents', 'auth-broker', 'auth-gateway', 'bench', 'commit', 'completions', 'config', 'dry-balance', 'gallery', 'grep', 'grievances', 'install', 'join', 'models', 'plugin', 'read', 'say', 'search', 'setup', 'shell', 'ssh', 'stats', 'tiny-models', 'token', 'ttsr', 'update', 'usage', 'worktree', 'q', 'wt')
return $skip -contains $Name
}
if ($env:ORCA_OMP_STATUS_EXTENSION) {
function Global:omp {
$orcaUseExtension = -not (__OrcaOmpShouldSkipExtension -Name ([string]($args[0])))
$orcaStatus = 0
$orcaCommand = Get-Command omp -CommandType Application,ExternalScript -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $orcaCommand) {
Write-Error "omp executable not found"
$orcaStatus = 127
} elseif ($orcaUseExtension -and $env:ORCA_OMP_STATUS_EXTENSION -and
(Test-Path -LiteralPath $env:ORCA_OMP_STATUS_EXTENSION)) {
if ($args.Count -gt 0 -and $args[0] -eq "launch") {
$orcaLaunchArgs = @($args | Select-Object -Skip 1)
& $orcaCommand.Source launch --extension $env:ORCA_OMP_STATUS_EXTENSION @orcaLaunchArgs
} else {
& $orcaCommand.Source --extension $env:ORCA_OMP_STATUS_EXTENSION @args
}
$orcaStatus = $LASTEXITCODE
} else {
& $orcaCommand.Source @args
$orcaStatus = $LASTEXITCODE
}

$global:LASTEXITCODE = $orcaStatus
}
}

function Global:__OrcaEscapeNativeArgs([string]$Program, [object[]]$Arguments) {
Set-StrictMode -Off
$mode = $PSNativeCommandArgumentPassing
$cmd = $Program -match '\.(bat|cmd)$'
if ($mode -eq 'Standard' -or ($mode -eq 'Windows' -and -not $cmd)) { return $Arguments }
$selfQuote = $cmd -or $PSVersionTable.PSVersion.Major -lt 6
foreach ($arg in $Arguments) {
if ($arg -isnot [string] -or $arg -notmatch '["\\]') { $arg; continue }
if ($selfQuote) { '"' + (($arg -replace '(\\*)"', '$1$1""') -replace '(\\+)\z', '$1$1') + '"' }
else { $arg -replace '(\\*)"', '$1$1\"' }
}
}
$orcaCodexCommand = Get-Command codex -ErrorAction SilentlyContinue | Select-Object -First 1
if ($orcaCodexCommand -and
$orcaCodexCommand.CommandType -in @("Application", "ExternalScript")) {
function Global:codex {
$exe = Get-Command codex -CommandType Application,ExternalScript -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source
if (-not $exe) {
Write-Error "codex executable not found"
$global:LASTEXITCODE = 127
return
}
$flags = @()
$dir = Split-Path $exe
$js = "$dir/node_modules/@openai/codex/bin/codex.js"
if ($exe -like '*.ps1' -and (Test-Path -LiteralPath $js)) {
$exe = if (Test-Path -LiteralPath "$dir/node.exe") { "$dir/node.exe" } else { 'node.exe' }
$flags = @($js)
}
if ($env:ORCA_CODEX_LAUNCH_PREFLIGHT) {
try {
& $env:ORCA_CODEX_LAUNCH_PREFLIGHT agent hooks prepare-codex *> $null
} catch {
}
}
if ($env:ORCA_CODEX_ISOLATE -ne '0' -and -not (@($args) -cmatch '^(agents|queue|--remote|--no-daemon|--remote=.*)$')) {
try {
if ((& $exe @flags --help 2>$null) -match '--no-daemon') {
$flags += '--no-daemon'
}
} catch {
}
}
$remoteClip = $env:ORCA_REMOTE_VIEWER_CLIPBOARD -eq '1' -and -not (Test-Path Env:SSH_CONNECTION) -and -not (Test-Path Env:SSH_TTY)
$identity = @()
if ($env:ORCA_CODEX_ISOLATE -ne '0' -and -not (@($args) -cmatch '^(agents|queue|--remote|--remote=.*)$')) {
foreach ($k in 'ORCA_TERMINAL_HANDLE','ORCA_PANE_KEY','ORCA_WORKTREE_ID','ORCA_WORKSPACE_ID','ORCA_USER_DATA_PATH') { $v = [Environment]::GetEnvironmentVariable($k); if ($v -and -not $v.Contains("'")) { $identity += '-c', "shell_environment_policy.set.$k='$v'" } }
if ($remoteClip -or $env:SSH_CONNECTION -ceq '127.0.0.1 0 127.0.0.1 0') { $identity += '-c', "shell_environment_policy.set.SSH_CONNECTION=''" }
}
$argv = @(__OrcaEscapeNativeArgs $exe (@($identity) + @($args)))
if ($remoteClip) { $env:SSH_CONNECTION = '127.0.0.1 0 127.0.0.1 0' }
$kitty = $env:ORCA_IMAGE_PROTOCOL -ceq 'kitty' -and -not (Test-Path Env:KITTY_WINDOW_ID)
if ($kitty) { $env:KITTY_WINDOW_ID = '0' }
try {
if ($MyInvocation.ExpectingInput) {
$input | & $exe @flags @argv
} else {
& $exe @flags @argv
}
} finally {
if ($remoteClip) { Remove-Item Env:SSH_CONNECTION }
if ($kitty) { Remove-Item Env:KITTY_WINDOW_ID }
}
$global:LASTEXITCODE = $LASTEXITCODE
}
}
Remove-Variable orcaCodexCommand -ErrorAction SilentlyContinue
$orcaClaudeCommand = Get-Command claude -ErrorAction SilentlyContinue | Select-Object -First 1
if (($env:ORCA_CLAUDE_PROFILE_POINTER -or $env:ORCA_CLAUDE_HOOK_PLUGIN_DIR -or $env:ORCA_IMAGE_PROTOCOL -ceq 'kitty') -and $orcaClaudeCommand -and
$orcaClaudeCommand.CommandType -in @("Application", "ExternalScript")) {
function Global:claude {
$names = @('CLAUDE_CONFIG_DIR', 'ORCA_CLAUDE_INJECTED_CONFIG_DIR', 'CLAUDE_CODE_FORCE_TERMINAL_IMAGES', 'CLAUDE_CODE_PLUGIN_DIRS', 'CLAUDE_CODE_OAUTH_TOKEN')
$saved = @{}
foreach ($name in $names) { $saved[$name] = [Environment]::GetEnvironmentVariable($name, 'Process') }
try {
if ($env:ORCA_IMAGE_PROTOCOL -ceq 'kitty' -and -not (Test-Path Env:CLAUDE_CODE_FORCE_TERMINAL_IMAGES)) {
$env:CLAUDE_CODE_FORCE_TERMINAL_IMAGES = '1'
}
$orcaClaudeHome = ''
if ($env:ORCA_CLAUDE_PROFILE_POINTER -and (Test-Path -LiteralPath $env:ORCA_CLAUDE_PROFILE_POINTER -PathType Leaf)) {
$orcaClaudeHome = [IO.File]::ReadAllText($env:ORCA_CLAUDE_PROFILE_POINTER).TrimEnd()
}
$own = ("$env:ORCA_CLAUDE_USER_CONFIG_DIR" -replace '/', '\').TrimEnd('\')
if (-not $env:ORCA_CLAUDE_PROFILE_POINTER -or (
$env:CLAUDE_CONFIG_DIR -and $env:CLAUDE_CONFIG_DIR -ne $env:ORCA_CLAUDE_INJECTED_CONFIG_DIR -and
(-not $own -or ("$env:CLAUDE_CONFIG_DIR" -replace '/', '\').TrimEnd('\') -ne $own))) {
} elseif (-not $orcaClaudeHome) {
Remove-Item Env:ORCA_CLAUDE_INJECTED_CONFIG_DIR -ErrorAction SilentlyContinue
if ($env:CLAUDE_CONFIG_DIR -and $env:ORCA_CLAUDE_USER_CONFIG_DIR) { $env:CLAUDE_CONFIG_DIR = $env:ORCA_CLAUDE_USER_CONFIG_DIR }
else { Remove-Item Env:CLAUDE_CONFIG_DIR -ErrorAction SilentlyContinue }
} elseif (-not [IO.Path]::IsPathRooted($orcaClaudeHome)) {
$global:LASTEXITCODE = 1
return
} else {
if (-not [IO.Directory]::Exists($orcaClaudeHome)) { $null = New-Item -ItemType Directory -Path $orcaClaudeHome -Force -ErrorAction SilentlyContinue }
Remove-Item Env:CLAUDE_CODE_OAUTH_TOKEN -ErrorAction SilentlyContinue
$env:CLAUDE_CONFIG_DIR = $orcaClaudeHome
$env:ORCA_CLAUDE_INJECTED_CONFIG_DIR = $orcaClaudeHome
}
$orcaPlugin = $env:ORCA_CLAUDE_HOOK_PLUGIN_DIR
$orcaConfig = $env:CLAUDE_CONFIG_DIR
$sep = [IO.Path]::PathSeparator
$plugins = @("$env:CLAUDE_CODE_PLUGIN_DIRS".Split($sep) | Where-Object { $_ })
if ($orcaPlugin -and $orcaConfig -and $orcaConfig -ne $env:ORCA_CLAUDE_INJECTED_CONFIG_DIR -and $plugins -notcontains $orcaPlugin -and
(Test-Path -LiteralPath (Join-Path $orcaPlugin 'hooks/hooks.json') -PathType Leaf) -and
-not (Select-String -Quiet -Pattern '\.orca.{1,2}agent-hooks|orca-agent-hook\.exe|-EncodedCommand JABQAHIAbwBnAHIAZQBzAHMAUAByAGUAZgBlAHIAZQBuAGMAZQA9ACcAUwBpAGwAZQBuAHQAbAB5AEMAbwBuAHQAaQBuAHUAZQAnADsA' -LiteralPath (Join-Path $orcaConfig 'settings.json') -ErrorAction SilentlyContinue)) {
$env:CLAUDE_CODE_PLUGIN_DIRS = (@($plugins) + $orcaPlugin) -join $sep
}
$binary = Get-Command claude -CommandType Application,ExternalScript -ErrorAction Stop | Select-Object -First 1
$claudeArgs = @(__OrcaEscapeNativeArgs $binary.Source $args)
if ($MyInvocation.ExpectingInput) { $input | & $binary.Source @claudeArgs } else { & $binary.Source @claudeArgs }
$global:LASTEXITCODE = $LASTEXITCODE
} catch { $global:LASTEXITCODE = 1; Write-Error $_ -ErrorAction Continue }
finally {
foreach ($name in $names) {
if ($null -eq $saved[$name]) { Remove-Item -LiteralPath "Env:$name" -ErrorAction SilentlyContinue }
else { [Environment]::SetEnvironmentVariable($name, $saved[$name], 'Process') }
}
}
}
}
Remove-Variable orcaClaudeCommand -ErrorAction SilentlyContinue


$Global:__OrcaOsc133State = @{
OriginalPrompt = $function:prompt
OriginalReadLine = $function:PSConsoleHostReadLine
HasSeenPrompt = $false
HasPSReadLine = $null -ne (Get-Module -Name PSReadLine)
Esc = [char]27
Bel = [char]7
}

function Global:prompt {
$fakeExitCode = [int](!$global:?)
Set-StrictMode -Off
$result = ""

if ($PWD.Provider.Name -eq 'FileSystem') {
$cwdPath = $PWD.ProviderPath
if ([System.IO.Path]::DirectorySeparatorChar -eq [char]92) {
$cwdPath = $cwdPath.Replace([char]92, [char]47)
$cwdPath = $cwdPath -replace '^//[?.]/UNC/', '//' -replace '^//[?.]/(?=[A-Za-z]:/)', ''
}
if ($cwdPath -match '^[A-Za-z]:/') { $cwdPath = '/' + $cwdPath }
$cwdPath = ($cwdPath.Split('/') | ForEach-Object { [System.Uri]::EscapeDataString($_) }) -join '/'
$result += "$($Global:__OrcaOsc133State.Esc)]7;file://localhost$cwdPath$($Global:__OrcaOsc133State.Bel)"
}

if ($Global:__OrcaOsc133State.HasSeenPrompt) {
$result += "$($Global:__OrcaOsc133State.Esc)]133;D;$fakeExitCode$($Global:__OrcaOsc133State.Bel)"
}
$Global:__OrcaOsc133State.HasSeenPrompt = $true

$result += "$($Global:__OrcaOsc133State.Esc)]133;A$($Global:__OrcaOsc133State.Bel)"
if ($fakeExitCode -ne 0) { Write-Error "failure" -ea ignore }
$result += $Global:__OrcaOsc133State.OriginalPrompt.Invoke()
$result += "$($Global:__OrcaOsc133State.Esc)]133;B$($Global:__OrcaOsc133State.Bel)"
$result
}

if ($Global:__OrcaOsc133State.HasPSReadLine) {
& {
$bound = Get-PSReadLineKeyHandler -Bound -ErrorAction SilentlyContinue
foreach ($pair in ('LeftArrow', 'b'), ('RightArrow', 'f')) {
$source = $bound | Where-Object Key -ceq "Alt+$($pair[1])" | Select-Object -First 1
if ($source -and -not ($bound | Where-Object Key -eq "Alt+$($pair[0])")) {
try { Set-PSReadLineKeyHandler -Chord "Alt+$($pair[0])" -Function $source.Function } catch {}
}
}
}
}

if ($Global:__OrcaOsc133State.HasPSReadLine -and
$null -ne $Global:__OrcaOsc133State.OriginalReadLine) {
function Global:PSConsoleHostReadLine {
$commandLine = $Global:__OrcaOsc133State.OriginalReadLine.Invoke()
[Console]::Write("$($Global:__OrcaOsc133State.Esc)]133;C$($Global:__OrcaOsc133State.Bel)")
return $commandLine
}
}
}
