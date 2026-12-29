# Work Tools 插件主密钥跨机器迁移脚本
#
# 背景：6 个加密插件（password-manager / db-doc / sql-console / ssh-session /
# k8s-forward / object-storage）的密码字段用 AES-256-GCM 加密，主密钥种子
# 存在 Windows 凭据管理器（每插件一条，TargetName = master-key.com.zj.worktools.<id>）。
# 直接拷贝 ~/.worktools/history/plugins/*.json 到新机器会因密钥不在而"解密失败"。
#
# 用法（用运行 Work Tools 的同一个 Windows 账户执行，无需管理员）：
#   旧机器：  pwsh scripts/migrate-keyring.ps1 -Action export -File wt-keys.json
#   新机器：  powershell -ExecutionPolicy Bypass -File scripts\migrate-keyring.ps1 -Action import -File wt-keys.json
#   （pwsh = PowerShell 7+；机器上没有就用系统自带 powershell 5.1，两者均可）
#   然后把旧机器的 ~/.worktools/history/plugins/*.json 拷到新机器同位置。
#
# 注意：
#   - 导出文件含明文主密钥，等同全部密码，导入完成后请删除。
#   - 新机器上如果已经启动过应用（生成了自己的新密钥）并重新保存过密码，
#     导入旧密钥后那些"新保存"的条目会解不开 —— 先导密钥再录，别混用。
#   - 导入后必须重启 Work Tools（插件进程内缓存了旧种子）。
#
# 实现说明：CredEnumerateW 枚举 → 按 TargetName 过滤 → blob/属性逐字节复制，
# 不依赖 keyring crate 的 blob 编码细节；CredWriteW 原样写回。

param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('export', 'import')]
    [string]$Action,

    [Parameter(Mandatory = $true)]
    [string]$File
)

$ErrorActionPreference = 'Stop'

# keyring TargetName 形如 master-key.com.zj.worktools.<plugin-id>
$TARGET_FILTER = 'com.zj.worktools'
$EXPECTED_SERVICES = @(
    'password-manager', 'db-doc', 'sql-console',
    'ssh-session', 'k8s-forward', 'object-storage'
)

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;

namespace WtKeyring
{
    public class KeyringAttr
    {
        public string Keyword { get; set; }
        public string ValueHex { get; set; }
    }

    public class KeyringEntry
    {
        public string TargetName { get; set; }
        public string UserName { get; set; }
        public string Comment { get; set; }
        public string TargetAlias { get; set; }
        public int Type { get; set; }
        public long Persist { get; set; }
        public string BlobHex { get; set; }
        public List<KeyringAttr> Attributes { get; set; }
    }

    public static class Migrator
    {
        const int CRED_TYPE_GENERIC = 1;
        const int ERROR_NOT_FOUND = 1168;

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        struct CREDENTIAL
        {
            public int Flags;
            public int Type;
            public IntPtr TargetName;
            public IntPtr Comment;
            public long LastWritten;            // FILETIME（写回时忽略）
            public uint CredentialBlobSize;
            public IntPtr CredentialBlob;
            public uint Persist;
            public uint AttributeCount;
            public IntPtr Attributes;
            public IntPtr TargetAlias;
            public IntPtr UserName;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        struct CREDENTIAL_ATTRIBUTE
        {
            public IntPtr Keyword;
            public uint ValueSize;
            public IntPtr Value;
        }

        [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool CredEnumerateW(string filter, uint flags, out uint count, out IntPtr pCredentials);

        [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool CredWriteW(ref CREDENTIAL credential, uint flags);

        [DllImport("advapi32.dll")]
        static extern void CredFree(IntPtr buffer);

        static string PtrStr(IntPtr p)
        {
            return p == IntPtr.Zero ? null : Marshal.PtrToStringUni(p);
        }

        static string PtrHex(IntPtr p, int len)
        {
            if (p == IntPtr.Zero || len == 0) return "";
            var b = new byte[len];
            Marshal.Copy(p, b, 0, len);
            return BitConverter.ToString(b).Replace("-", "");
        }

        /// 枚举当前用户全部凭据，返回 TargetName 含过滤串的泛型凭据（逐字段深拷贝）。
        public static List<KeyringEntry> Export(string targetContains)
        {
            uint count;
            IntPtr pCreds;
            if (!CredEnumerateW(null, 0, out count, out pCreds))
            {
                int err = Marshal.GetLastWin32Error();
                if (err == ERROR_NOT_FOUND) return new List<KeyringEntry>();
                throw new Exception("CredEnumerateW 失败: Win32 error " + err);
            }
            var result = new List<KeyringEntry>();
            try
            {
                for (int i = 0; i < count; i++)
                {
                    IntPtr pCred = Marshal.ReadIntPtr(pCreds, i * IntPtr.Size);
                    var cred = Marshal.PtrToStructure<CREDENTIAL>(pCred);
                    string target = PtrStr(cred.TargetName);
                    if (target == null || cred.Type != CRED_TYPE_GENERIC) continue;
                    if (target.IndexOf(targetContains, StringComparison.OrdinalIgnoreCase) < 0) continue;

                    var e = new KeyringEntry
                    {
                        TargetName = target,
                        UserName = PtrStr(cred.UserName),
                        Comment = PtrStr(cred.Comment),
                        TargetAlias = PtrStr(cred.TargetAlias),
                        Type = cred.Type,
                        Persist = cred.Persist,
                        BlobHex = PtrHex(cred.CredentialBlob, (int)cred.CredentialBlobSize),
                        Attributes = new List<KeyringAttr>(),
                    };
                    int attrSize = Marshal.SizeOf<CREDENTIAL_ATTRIBUTE>();
                    for (int a = 0; a < cred.AttributeCount; a++)
                    {
                        var attr = Marshal.PtrToStructure<CREDENTIAL_ATTRIBUTE>(
                            IntPtr.Add(cred.Attributes, a * attrSize));
                        e.Attributes.Add(new KeyringAttr
                        {
                            Keyword = PtrStr(attr.Keyword),
                            ValueHex = PtrHex(attr.Value, (int)attr.ValueSize)
                        });
                    }
                    result.Add(e);
                }
            }
            finally { CredFree(pCreds); }
            return result;
        }

        static IntPtr AllocStr(string s)
        {
            return string.IsNullOrEmpty(s) ? IntPtr.Zero : Marshal.StringToHGlobalUni(s);
        }

        static IntPtr AllocHex(string hex)
        {
            if (string.IsNullOrEmpty(hex)) return IntPtr.Zero;
            int len = hex.Length / 2;
            var b = new byte[len];
            for (int i = 0; i < len; i++) b[i] = Convert.ToByte(hex.Substring(i * 2, 2), 16);
            IntPtr p = Marshal.AllocHGlobal(len);
            Marshal.Copy(b, 0, p, len);
            return p;
        }

        /// 逐条 CredWriteW 原样写回（覆盖同名凭据）。
        public static void Import(List<KeyringEntry> entries)
        {
            foreach (var e in entries)
            {
                if (e.Type != CRED_TYPE_GENERIC)
                    throw new Exception("仅支持泛型凭据，拒绝写入: " + e.TargetName);

                var toFree = new List<IntPtr>();
                var cred = new CREDENTIAL
                {
                    Flags = 0,
                    Type = CRED_TYPE_GENERIC,
                    TargetName = AllocStr(e.TargetName),
                    UserName = AllocStr(e.UserName),
                    TargetAlias = AllocStr(e.TargetAlias),
                    Comment = AllocStr(e.Comment),
                    CredentialBlobSize = (uint)(e.BlobHex == null ? 0 : e.BlobHex.Length / 2),
                    CredentialBlob = AllocHex(e.BlobHex),
                    // 0 不是合法持久化值；来源缺失时退到 LOCAL_MACHINE
                    Persist = (uint)(e.Persist == 0 ? 2 : e.Persist),
                };
                if (cred.TargetName != IntPtr.Zero) toFree.Add(cred.TargetName);
                if (cred.UserName != IntPtr.Zero) toFree.Add(cred.UserName);
                if (cred.TargetAlias != IntPtr.Zero) toFree.Add(cred.TargetAlias);
                if (cred.Comment != IntPtr.Zero) toFree.Add(cred.Comment);
                if (cred.CredentialBlob != IntPtr.Zero) toFree.Add(cred.CredentialBlob);

                try
                {
                    if (e.Attributes != null && e.Attributes.Count > 0)
                    {
                        int attrSize = Marshal.SizeOf<CREDENTIAL_ATTRIBUTE>();
                        IntPtr arr = Marshal.AllocHGlobal(attrSize * e.Attributes.Count);
                        toFree.Add(arr);
                        for (int i = 0; i < e.Attributes.Count; i++)
                        {
                            var a = e.Attributes[i];
                            IntPtr kw = AllocStr(a.Keyword);
                            IntPtr val = AllocHex(a.ValueHex);
                            if (kw != IntPtr.Zero) toFree.Add(kw);
                            if (val != IntPtr.Zero) toFree.Add(val);
                            var attr = new CREDENTIAL_ATTRIBUTE
                            {
                                Keyword = kw,
                                ValueSize = (uint)(a.ValueHex == null ? 0 : a.ValueHex.Length / 2),
                                Value = val,
                            };
                            Marshal.StructureToPtr(attr, IntPtr.Add(arr, i * attrSize), false);
                        }
                        cred.AttributeCount = (uint)e.Attributes.Count;
                        cred.Attributes = arr;
                    }

                    if (!CredWriteW(ref cred, 0))
                        throw new Exception("CredWriteW 失败: " + e.TargetName + " (Win32 error " + Marshal.GetLastWin32Error() + ")");
                }
                finally
                {
                    foreach (IntPtr p in toFree) if (p != IntPtr.Zero) Marshal.FreeHGlobal(p);
                }
            }
        }
    }
}
'@

function Export-Keys {
    $entries = [WtKeyring.Migrator]::Export($TARGET_FILTER)
    if ($entries.Count -eq 0) {
        Write-Host "未找到任何 Work Tools 凭据。" -ForegroundColor Red
        Write-Host "请确认：1) 在运行 Work Tools 的那个 Windows 账户下执行；2) 旧机器上用过加密插件。" -ForegroundColor Yellow
        exit 1
    }

    $entries | ConvertTo-Json -Depth 5 | Set-Content -Path $File -Encoding utf8

    Write-Host "已导出 $($entries.Count) 条主密钥凭据 → $File" -ForegroundColor Green
    foreach ($e in $entries) {
        $blobLen = if ($e.BlobHex) { $e.BlobHex.Length / 2 } else { 0 }
        Write-Host ("  {0}  (blob {1} bytes, {2} attrs)" -f $e.TargetName, $blobLen, $e.Attributes.Count)
    }

    # 完整性提醒：哪些加密插件在旧机器上没有密钥（其数据本来就无从迁移）
    $found = $entries | ForEach-Object { $_.TargetName }
    foreach ($svc in $EXPECTED_SERVICES) {
        if (-not ($found | Where-Object { $_ -like "*.$svc" })) {
            Write-Host "  ⚠ $svc 在本机没有密钥（该插件未使用过？）" -ForegroundColor Yellow
        }
    }
    Write-Host ""
    Write-Host "⚠ 此文件等同于全部密码，传输时加密、导入后删除。" -ForegroundColor Yellow
    Write-Host "下一步：把文件拷到新机器，再拷 ~/.worktools/history/plugins/*.json，然后执行 import。" -ForegroundColor Cyan
}

function Import-Keys {
    if (-not (Test-Path $File)) {
        Write-Host "文件不存在: $File" -ForegroundColor Red
        exit 1
    }
    # PS 5.1 的 ConvertFrom-Json 把 JSON 数组当单个对象输出，@() 包管道会多包一层
    # （$data[0] 变成整个数组）；先赋值再统一包一层，5.1/7 行为归一
    $raw = Get-Content -Raw $File | ConvertFrom-Json
    $data = @($raw)
    if ($data.Count -eq 0) {
        Write-Host "文件里没有凭据条目。" -ForegroundColor Red
        exit 1
    }

    $list = New-Object 'System.Collections.Generic.List[WtKeyring.KeyringEntry]'
    foreach ($e in $data) {
        $entry = [WtKeyring.KeyringEntry]::new()
        $entry.TargetName = [string]$e.TargetName
        $entry.UserName = [string]$e.UserName
        $entry.Comment = [string]$e.Comment
        $entry.TargetAlias = [string]$e.TargetAlias
        $entry.Type = [int]$e.Type
        $entry.Persist = [long]$e.Persist
        $entry.BlobHex = [string]$e.BlobHex
        $entry.Attributes = New-Object 'System.Collections.Generic.List[WtKeyring.KeyringAttr]'
        if ($null -ne $e.Attributes) {
            foreach ($a in @($e.Attributes)) {
                $attr = [WtKeyring.KeyringAttr]::new()
                $attr.Keyword = [string]$a.Keyword
                $attr.ValueHex = [string]$a.ValueHex
                $entry.Attributes.Add($attr)
            }
        }
        $list.Add($entry)
    }

    [WtKeyring.Migrator]::Import($list)

    Write-Host "已导入 $($list.Count) 条主密钥凭据（同名覆盖）：" -ForegroundColor Green
    foreach ($e in $list) { Write-Host "  $($e.TargetName)" }
    Write-Host ""
    Write-Host "下一步：" -ForegroundColor Cyan
    Write-Host "  1. 确认 ~/.worktools/history/plugins/*.json 已从旧机器拷贝到位"
    Write-Host "  2. 重启 Work Tools（插件进程内缓存了旧密钥种子）"
    Write-Host "  3. 删除密钥文件 $File" -ForegroundColor Yellow
    Write-Host "注：若导入前在新机器上重新保存过密码，那些条目会解不开，需重录。" -ForegroundColor Yellow
}

if ($Action -eq 'export') { Export-Keys } else { Import-Keys }
