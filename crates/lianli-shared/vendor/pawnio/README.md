# PawnIO modules

Signed modules that the Windows daemon loads into the PawnIO driver. The
driver rejects any copy that does not carry the author's signature, so the
files must not be rebuilt or edited.

| File | The daemon uses it for |
|---|---|
| `AMDFamily17.bin` | AMD Zen (families 17h to 1Ah) control and per-die temperatures, through its SMN read |
| `LpcIO.bin` | Motherboard sensor chips (Super I/O), through its restricted port access |
| `IntelMSR.bin` | Intel CPU package temperature. Only its read function is called |

| | |
|---|---|
| Source | <https://github.com/namazso/PawnIO.Modules> |
| Release | `0.2.12`, asset `release_0_2_12.zip` |
| Archive SHA-256 | `09698897ce19b92f1043a2e322cfcf0b1fe823e0b576971b178a65244fb0af9d` |
| `AMDFamily17.bin` SHA-256 | `dae74615761b78bdf064dfb3e136252ddcc6fc727d88f14738d0e5800d427a91` |
| `LpcIO.bin` SHA-256 | `b3896a1cab0d808fca31fe2ebcae045d59dac690da87b17c858bb8da357eb45e` |
| `IntelMSR.bin` SHA-256 | `30a5a302283de1e080dfee99e686eca91d7e53e911095cb91a320fb961f1ce12` |
| License | LGPL-2.1-or-later, see `COPYING` |

The PawnIO driver itself is not bundled. Install it from <https://pawnio.eu>.
