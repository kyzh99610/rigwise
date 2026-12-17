# PawnIO modules (third-party, LGPL-2.1)

These `.bin` files are the official, signed PawnIO modules, unchanged.

- Source code: https://github.com/namazso/PawnIO.Modules (tag 0.2.12)
- Release asset: `release_0_2_12.zip`, SHA-256 `09698897ce19b92f1043a2e322cfcf0b1fe823e0b576971b178a65244fb0af9d`
- Licence: GNU LGPL 2.1, see `COPYING` in this folder
- Copyright: namazso and the PawnIO.Modules contributors

The PawnIO driver checks namazso's RSA signature inside each module before loading it, so these
files cannot be modified. RigWise talks to the driver only through DeviceIoControl and does not
link PawnIOLib.

RyzenSMU.bin also offers raw SMU commands and SMU register writes (`ioctl_send_smu_command`,
`ioctl_write_smu_register`). RigWise never calls them: it uses only `ioctl_get_code_name`,
`ioctl_get_smu_version`, `ioctl_resolve_pm_table`, `ioctl_update_pm_table` and `ioctl_read_pm_table`
(see `src/smu.rs`).

| File | SHA-256 |
| --- | --- |
| IntelMSR.bin | 30a5a302283de1e080dfee99e686eca91d7e53e911095cb91a320fb961f1ce12 |
| AMDFamily17.bin | dae74615761b78bdf064dfb3e136252ddcc6fc727d88f14738d0e5800d427a91 |
| SmbusI801.bin | a0f7d066e7efda28c0e754c1f52dbd8dc280d388ba8575b514a80cb67490530c |
| SmbusPIIX4.bin | 91f9b4b1c39e3d399ce48477a89d8f6bd3e58a2241064a4daec3a1513dff56e5 |
| IntelMCHBAR.bin | 3f82b832d99b4aac37d2a20fdb7c9baa2a3bc0488612c9019c9484eb0e8a6eae |
| LpcIO.bin | b3896a1cab0d808fca31fe2ebcae045d59dac690da87b17c858bb8da357eb45e |
| RyzenSMU.bin | 301d9ca397108e09f31bfbd5ac4c9bb4f352a5de68532c32db3ba7ddcde93450 |
| IntelPCHThermal.bin | 478500ae78aebef3ae7a0b5fe4848d2d5737e8f7c5d51200c284a61c21d7865d |
