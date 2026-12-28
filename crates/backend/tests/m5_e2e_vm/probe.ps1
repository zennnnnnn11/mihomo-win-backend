# Embedded with BatchLogon.cs. Rust can invoke the same cleanup after a hard timeout.
Set-StrictMode -Version Latest
if ($env:MIHOMO_VM_OS_TESTS -ne '1' -or [Environment]::MachineName -ne 'DESKTOP-1RDAL33' -or
    [Diagnostics.Process]::GetCurrentProcess().SessionId -ne 0) {
    throw 'Wrong guest or session'
}
if ($env:M6_ACTION -cnotin 'probe','cleanup' -or
    $env:M6_FIXTURE -cnotmatch '^MihomoM5-[a-zA-Z0-9]+$' -or
    $env:M6_HOME -ne "C:\mihomo-test\$env:M6_FIXTURE" -or
    $env:M6_ACCOUNT -cnotmatch '^M6[0-9a-f]{16}$') {
    throw 'Invalid guest fixture'
}
$owner = [Security.Principal.WindowsIdentity]::GetCurrent()
if (-not [Security.Principal.WindowsPrincipal]::new($owner).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Expected the elevated fixture owner'
}

function Assert-ProbeUser($candidate) {
    if ($candidate.Name -cne $env:M6_ACCOUNT -or
        $candidate.Description -cne $env:M6_FIXTURE -or
        $candidate.SID.Value -notmatch '^S-1-5-21-\d+-\d+-\d+-\d+$' -or
        $candidate.SID -eq $owner.User) {
        throw 'Refusing to modify an unrelated account'
    }
}

$cleanupOnly = $env:M6_ACTION -ceq 'cleanup'
$taskName = "Mihomo-$env:M6_ACCOUNT"
$account = "$([Environment]::MachineName)\$env:M6_ACCOUNT"
$stdout = Join-Path $env:M6_HOME 'scratch\probe.out'
$stderr = Join-Path $env:M6_HOME 'scratch\probe.err'
$task = $null
$user = $null
$password = [Security.SecureString]::new()
try {
    if ($cleanupOnly) {
        $user = Get-LocalUser | Where-Object Name -eq $env:M6_ACCOUNT
    }
    $scheduler = New-Object -ComObject Schedule.Service
    $scheduler.Connect()
    $folder = $scheduler.GetFolder('\')
    if ($cleanupOnly) {
        $task = $folder.GetTasks(0) | Where-Object {
            $_.Name -eq $taskName -and $_.Definition.RegistrationInfo.Description -ceq $env:M6_FIXTURE
        }
        return  # The same finally runs for both paths.
    }

    # Compile before creating an account. Only this process sees the password.
    Add-Type -TypeDefinition $batchLogonSource
    $bytes = [byte[]]::new(24)
    $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
    try { $rng.GetBytes($bytes) } finally { $rng.Dispose() }
    foreach ($c in ('Aa1!' + [Convert]::ToBase64String($bytes)).ToCharArray()) {
        $password.AppendChar($c)
    }
    $password.MakeReadOnly()
    $user = New-LocalUser -Name $env:M6_ACCOUNT -Description $env:M6_FIXTURE -Password $password
    Assert-ProbeUser $user
    if (Get-LocalGroupMember -SID 'S-1-5-32-544' | Where-Object SID -eq $user.SID) {
        throw 'Expected a separate non-administrator'
    }

    # Only scratch inherits a grant. Traversal on the fixture itself is non-inheriting.
    $grants = @{
        $env:M6_HOME              = '(X)'
        "$env:M6_HOME\probe.exe"  = 'RX'
        "$env:M6_HOME\probe.json" = 'R'
        "$env:M6_HOME\scratch"    = '(OI)(CI)M'
    }
    foreach ($path in $grants.Keys) {
        & "$env:SystemRoot\System32\icacls.exe" $path /grant ("*{0}:{1}" -f $user.SID.Value, $grants[$path])
        if ($LASTEXITCODE -ne 0) { throw "Cannot provision probe access to $path" }
    }

    $definition = $scheduler.NewTask(0)
    $definition.RegistrationInfo.Description = $env:M6_FIXTURE
    $definition.Principal.UserId = $account
    $definition.Principal.LogonType = 1  # TASK_LOGON_PASSWORD
    $definition.Principal.RunLevel = 0  # TASK_RUNLEVEL_LUA (Limited)
    $definition.Settings.AllowDemandStart = $true
    $definition.Settings.DisallowStartIfOnBatteries = $false
    $definition.Settings.StopIfGoingOnBatteries = $false
    $definition.Settings.ExecutionTimeLimit = 'PT30S'
    $action = $definition.Actions.Create(0)  # TASK_ACTION_EXEC
    $action.Path = Join-Path ([Environment]::SystemDirectory) 'cmd.exe'
    $action.WorkingDirectory = [Environment]::SystemDirectory
    # Only a numeric SID and the validated fixture path enter the command.
    $action.Arguments = ('/d /q /v:off /c set "MIHOMO_VM_OS_TESTS=1"&&set "M6_PROBE_MODE=1"&&' +
        'set "M6_SID={0}"&&"{1}\probe.exe" --ignored --exact full_stack_windows_guest --nocapture ' +
        '1>"{2}" 2>"{3}"') -f $user.SID.Value, $env:M6_HOME, $stdout, $stderr

    # W-022: COM registration alone left this SID without SeBatchLogonRight.
    [ProbeBatchLogon]::Set($user.SID, $true)
    # TASK_CREATE refuses collisions. Pass the password only to the registration API.
    $task = $folder.RegisterTaskDefinition($taskName, $definition, 2, $account,
        [Net.NetworkCredential]::new($account, $password).Password, 1, $null)
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $null = $task.Run($null)
    do {
        Start-Sleep -Milliseconds 100
        $current = $folder.GetTask($taskName)
        $result = $current.LastTaskResult
        # A newly registered task can still report Ready before the run starts.
        if ($current.State -eq 3 -and $result -notin 0x41301,0x41303,0x41325 -and
            ($result -ne 0 -or [IO.File]::Exists($stdout))) { break }
        if ($timer.Elapsed.TotalSeconds -ge 30) {
            $hint = if ($result -eq 0x41303) {
                "SCHED_S_TASK_HAS_NOT_RUN. Check Security Event 4625 for $account, logon type 4, status 0xC000015B."
            } else { '' }
            throw ('Standard-user probe timed out (state {0}, result 0x{1:X8}) {2}' -f $current.State, $result, $hint)
        }
    } while ($true)

    if ($result -eq 0x4131C -or ($result -band 0xffff) -eq 1385) {
        throw 'Batch logon denied. Check SeBatchLogonRight and SeDenyBatchLogonRight in the guest.'
    }
    $out = if ([IO.File]::Exists($stdout)) { [IO.File]::ReadAllText($stdout) } else { '' }
    $err = if ([IO.File]::Exists($stderr)) { [IO.File]::ReadAllText($stderr) } else { '' }
    # libtest also exits successfully if a misspelled filter selected zero tests.
    if ($result -ne 0 -or -not $out.Contains('M6_PROBE_PASSED')) {
        throw ('Standard-user probe failed (0x{0:X8}) {1} {2}' -f $result, $out, $err)
    }
} catch {
    if (($_.Exception.GetBaseException().HResult -band 0xffff) -eq 1385) {
        throw 'Task Scheduler could not log on the probe. Check guest batch logon policy.'
    }
    throw
} finally {
    try {
        $password.Dispose()
        if ($null -ne $task) {
            try {
                if ($task.State -in 2,4) { $task.Stop(0) }
            } finally {
                $folder.DeleteTask($taskName, 0)
            }
        }
    } finally {
        if ($null -ne $user) {
            Assert-ProbeUser $user
            if ($cleanupOnly) { Add-Type -TypeDefinition $batchLogonSource }
            # A failed revoke must leave the local account resolvable for Rust's retry.
            [ProbeBatchLogon]::Set($user.SID, $false)
            Remove-LocalUser -SID $user.SID
            if (Get-LocalUser | Where-Object SID -eq $user.SID) {
                throw 'Probe account survived cleanup'
            }
        }
    }
}
