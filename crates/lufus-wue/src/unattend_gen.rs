//! `Autounattend.xml` / `unattend.xml` generator ported from Rufus 4.16 `src/wue.c:CreateUnattendXml()`.

use lufus_core::WueOptions;

/// Generate a Rufus-compatible Windows `unattend.xml` covering all enabled passes:
/// `windowsPE`, `specialize`, `oobeSystem`, and `offlineServicing`.
pub fn generate_unattend_xml(opts: &WueOptions, arch: &str, is_windows_to_go: bool) -> String {
    let mut xml = String::with_capacity(4096);
    xml.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n");
    xml.push_str("<unattend xmlns=\"urn:schemas-microsoft-com:unattend\">\r\n");

    // 1. windowsPE pass (Standard install TPM/RAM/SecureBoot bypasses)
    if !is_windows_to_go && opts.bypass_tpm_ram_secureboot {
        xml.push_str("  <settings pass=\"windowsPE\">\r\n");
        xml.push_str(&format!(
            "    <component name=\"Microsoft-Windows-Setup\" processorArchitecture=\"{arch}\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\">\r\n"
        ));
        xml.push_str("      <RunSynchronous>\r\n");
        for (idx, name) in [
            (1, "BypassTPMCheck"),
            (2, "BypassSecureBootCheck"),
            (3, "BypassRAMCheck"),
        ] {
            xml.push_str(&format!(
                "        <RunSynchronousCommand wcm:action=\"add\">\r\n\
                 \x20         <Order>{idx}</Order>\r\n\
                 \x20         <Path>reg add HKLM\\SYSTEM\\Setup\\LabConfig /v {name} /t REG_DWORD /d 1 /f</Path>\r\n\
                 \x20       </RunSynchronousCommand>\r\n"
            ));
        }
        xml.push_str("      </RunSynchronous>\r\n");
        xml.push_str("    </component>\r\n");
        xml.push_str("  </settings>\r\n");
    }

    // 2. specialize pass (BypassNRO / MSA bypass)
    if opts.bypass_msa {
        xml.push_str("  <settings pass=\"specialize\">\r\n");
        xml.push_str(&format!(
            "    <component name=\"Microsoft-Windows-Deployment\" processorArchitecture=\"{arch}\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\">\r\n"
        ));
        xml.push_str("      <RunSynchronous>\r\n");
        xml.push_str(
            "        <RunSynchronousCommand wcm:action=\"add\">\r\n\
             \x20         <Order>1</Order>\r\n\
             \x20         <Path>reg add HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\OOBE /v BypassNRO /t REG_DWORD /d 1 /f</Path>\r\n\
             \x20       </RunSynchronousCommand>\r\n",
        );
        xml.push_str("      </RunSynchronous>\r\n");
        xml.push_str("    </component>\r\n");
        xml.push_str("  </settings>\r\n");
    }

    // 3. oobeSystem pass (telemetry, local account, BitLocker disable)
    if opts.disable_data_collection || opts.local_account_name.is_some() || opts.disable_bitlocker {
        xml.push_str("  <settings pass=\"oobeSystem\">\r\n");
        if opts.disable_data_collection || opts.local_account_name.is_some() {
            xml.push_str(&format!(
                "    <component name=\"Microsoft-Windows-Shell-Setup\" processorArchitecture=\"{arch}\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\">\r\n"
            ));
            if opts.disable_data_collection {
                xml.push_str(
                    "      <OOBE>\r\n\
                     \x20       <ProtectYourPC>3</ProtectYourPC>\r\n\
                     \x20       <HideEULAPage>true</HideEULAPage>\r\n\
                     \x20     </OOBE>\r\n",
                );
            }
            if let Some(user) = opts.local_account_name.as_deref() {
                let safe_user = escape_xml(user);
                xml.push_str(&format!(
                    "      <UserAccounts>\r\n\
                     \x20       <LocalAccounts>\r\n\
                     \x20         <LocalAccount wcm:action=\"add\">\r\n\
                     \x20           <Name>{safe_user}</Name>\r\n\
                     \x20           <Group>Administrators</Group>\r\n\
                     \x20           <Password><Value></Value><PlainText>true</PlainText></Password>\r\n\
                     \x20         </LocalAccount>\r\n\
                     \x20       </LocalAccounts>\r\n\
                     \x20     </UserAccounts>\r\n"
                ));
            }
            xml.push_str("    </component>\r\n");
        }
        if opts.disable_bitlocker {
            xml.push_str(&format!(
                "    <component name=\"Microsoft-Windows-SecureStartup-FilterDriver\" processorArchitecture=\"{arch}\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\">\r\n\
                 \x20     <PreventDeviceEncryption>true</PreventDeviceEncryption>\r\n\
                 \x20   </component>\r\n"
            ));
        }
        xml.push_str("  </settings>\r\n");
    }

    // 4. offlineServicing pass (Windows To Go SanPolicy=4 & optional S-Mode)
    if opts.offline_internal_drives || opts.enforce_s_mode {
        xml.push_str("  <settings pass=\"offlineServicing\">\r\n");
        if opts.offline_internal_drives {
            xml.push_str(&format!(
                "    <component name=\"Microsoft-Windows-PartitionManager\" processorArchitecture=\"{arch}\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\">\r\n\
                 \x20     <SanPolicy>4</SanPolicy>\r\n\
                 \x20   </component>\r\n"
            ));
        }
        if opts.enforce_s_mode {
            xml.push_str(&format!(
                "    <component name=\"Microsoft-Windows-CodeIntegrity\" processorArchitecture=\"{arch}\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\">\r\n\
                 \x20     <SkuPolicyRequired>1</SkuPolicyRequired>\r\n\
                 \x20   </component>\r\n"
            ));
        }
        xml.push_str("  </settings>\r\n");
    }

    xml.push_str("</unattend>\r\n");
    xml
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_wtg_unattend_with_san_policy_4_and_msa_bypass() {
        let opts = WueOptions {
            bypass_msa: true,
            disable_data_collection: true,
            disable_bitlocker: true,
            offline_internal_drives: true,
            local_account_name: Some("Anderson".into()),
            ..Default::default()
        };
        let xml = generate_unattend_xml(&opts, "amd64", true);
        assert!(xml.contains("<SanPolicy>4</SanPolicy>"));
        assert!(xml.contains("BypassNRO"));
        assert!(xml.contains("<Name>Anderson</Name>"));
        assert!(xml.contains("<PreventDeviceEncryption>true</PreventDeviceEncryption>"));
        assert!(!xml.contains("windowsPE"));
    }
}
