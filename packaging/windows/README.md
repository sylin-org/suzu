# Windows release files

The tag workflow compiles once, then sends `suzu-windows-x86_64.exe` and the
ZIP installer `install.ps1` to the [Sylin signing workflow](https://github.com/sylin-org/.github/tree/main/signing).
The package job uses only the returned files. It verifies both ZIP entries
against those inputs. Release verification compares the standalone executable
again before publication. The npm pins come from the final checksums.

Local and scheduled builds stay unsigned. During migration, `enforce: false`
keeps the existing tag path usable. Use `signing_proof` on the preauthorized
main commit without a tag to rehearse. After successful verification require
signing on version tags. Do not copy a signed installer back into source.
