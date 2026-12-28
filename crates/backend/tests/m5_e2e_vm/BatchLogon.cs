// Compiled by Windows PowerShell 5.1 in the guest. This binding can only change
// the one batch-logon right on a single account in the local policy.
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Principal;

public static class ProbeBatchLogon
{
    const string Right = "SeBatchLogonRight";
    const uint PolicyLookupNames = 0x0800;
    const uint PolicyCreateAccount = 0x0010;
    const uint StatusObjectNameNotFound = 0xC0000034;

    [StructLayout(LayoutKind.Sequential)]
    struct ObjectAttributes
    {
        public uint Length;
        public IntPtr RootDirectory, ObjectName;
        public uint Attributes;
        public IntPtr SecurityDescriptor, SecurityQualityOfService;
    }

    [StructLayout(LayoutKind.Sequential)]
    struct LsaString
    {
        public ushort Length, MaximumLength;
        public IntPtr Buffer;
    }

    [DllImport("advapi32.dll")]
    static extern uint LsaOpenPolicy(IntPtr system, ref ObjectAttributes attributes,
                                    uint access, out IntPtr policy);
    [DllImport("advapi32.dll")]
    static extern uint LsaAddAccountRights(IntPtr policy, byte[] sid, ref LsaString right, uint count);
    [DllImport("advapi32.dll")]
    static extern uint LsaRemoveAccountRights(IntPtr policy, byte[] sid,
        [MarshalAs(UnmanagedType.U1)] bool allRights, ref LsaString right, uint count);
    [DllImport("advapi32.dll")]
    static extern uint LsaEnumerateAccountRights(IntPtr policy, byte[] sid,
                                                 out IntPtr rights, out uint count);
    [DllImport("advapi32.dll")]
    static extern uint LsaFreeMemory(IntPtr buffer);
    [DllImport("advapi32.dll")]
    static extern uint LsaClose(IntPtr policy);
    [DllImport("advapi32.dll")]
    static extern uint LsaNtStatusToWinError(uint status);

    static void Check(string operation, uint status)
    {
        if (status == 0) return;
        int error = (int)LsaNtStatusToWinError(status);
        throw new Win32Exception(error, String.Format(
            "{0} failed (NTSTATUS 0x{1:X8}, Win32 {2})", operation, status, error));
    }

    static bool Assigned(IntPtr policy, byte[] sid)
    {
        IntPtr rights;
        uint count;
        uint status = LsaEnumerateAccountRights(policy, sid, out rights, out count);
        // LSA drops its account record when the last right is removed.
        if (status == StatusObjectNameNotFound) return false;
        Check("LsaEnumerateAccountRights", status);
        try
        {
            int size = Marshal.SizeOf(typeof(LsaString));
            for (int i = 0; i < count; ++i)
            {
                IntPtr entry = IntPtr.Add(rights, checked(i * size));
                LsaString name = (LsaString)Marshal.PtrToStructure(entry, typeof(LsaString));
                string text = Marshal.PtrToStringUni(name.Buffer, name.Length / 2);
                if (String.Equals(text, Right, StringComparison.OrdinalIgnoreCase)) return true;
            }
            return false;
        }
        finally
        {
            if (rights != IntPtr.Zero) Check("LsaFreeMemory", LsaFreeMemory(rights));
        }
    }

    public static void Set(SecurityIdentifier account, bool grant)
    {
        if (!account.IsAccountSid()) throw new ArgumentException("Expected an account SID");
        byte[] sid = new byte[account.BinaryLength];
        account.GetBinaryForm(sid, 0);
        ObjectAttributes attributes = new ObjectAttributes();
        uint access = PolicyLookupNames | (grant ? PolicyCreateAccount : 0u);
        IntPtr policy;
        Check("LsaOpenPolicy", LsaOpenPolicy(IntPtr.Zero, ref attributes, access, out policy));
        try
        {
            // Cleanup may run again after a successful revoke or before a grant.
            if (!grant && !Assigned(policy, sid)) return;
            LsaString right = new LsaString();
            right.Length = (ushort)(Right.Length * 2);
            right.MaximumLength = (ushort)(right.Length + 2);
            right.Buffer = Marshal.StringToHGlobalUni(Right);
            try
            {
                if (grant)
                    Check("LsaAddAccountRights", LsaAddAccountRights(policy, sid, ref right, 1));
                else
                    Check("LsaRemoveAccountRights", LsaRemoveAccountRights(policy, sid, false, ref right, 1));
            }
            finally { Marshal.FreeHGlobal(right.Buffer); }
            if (Assigned(policy, sid) != grant)
                throw new InvalidOperationException("SeBatchLogonRight verification failed for " + account.Value);
        }
        finally { Check("LsaClose", LsaClose(policy)); }
    }
}
