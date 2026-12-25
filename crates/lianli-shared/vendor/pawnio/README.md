# PawnIO module

`AMDFamily17.bin` is the signed PawnIO module that reads AMD Zen (families 17h
to 1Ah) MSR and SMN registers. The Windows daemon loads it into the PawnIO
driver to read the CPU control temperature. The driver rejects any copy that
does not carry the author's signature, so the file must not be rebuilt or
edited.

| | |
|---|---|
| Source | <https://github.com/namazso/PawnIO.Modules> |
| Release | `0.2.12`, asset `release_0_2_12.zip` |
| Archive SHA-256 | `09698897ce19b92f1043a2e322cfcf0b1fe823e0b576971b178a65244fb0af9d` |
| Module SHA-256 | `dae74615761b78bdf064dfb3e136252ddcc6fc727d88f14738d0e5800d427a91` |
| License | LGPL-2.1-or-later, see `COPYING` |

The PawnIO driver itself is not bundled. Install it from <https://pawnio.eu>.
