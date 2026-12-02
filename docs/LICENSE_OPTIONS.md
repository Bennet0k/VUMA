# License options for VUMA

VUMA selected [MPL-2.0](../LICENSE) on 2026-12-02. This page records the options considered for code whose rights the VUMA owner can license.

| Option | What downstream distributors may do | What they owe |
| --- | --- | --- |
| [MIT](https://opensource.org/license/mit) | Use VUMA commercially, embed it in closed products and keep changes private | Retain copyright and license notices in copies or substantial portions |
| [Apache-2.0](https://www.apache.org/licenses/LICENSE-2.0) | Use VUMA in open or closed products. Receives an express patent license from contributors for covered claims | Preserve applicable notices and license, mark changed files and carry forward applicable NOTICE attributions when present. Patent litigation can terminate the patent grant |
| [MIT OR Apache-2.0](https://rust-lang.org/policies/licenses/) | Choose either set of terms. Common practice in the Rust ecosystem | Follow the chosen license. VUMA distributes the two license texts and identifies the SPDX expression |
| [MPL-2.0](https://www.mozilla.org/en-US/MPL/2.0/) | Combine VUMA files with independently licensed files, including in a proprietary larger work | Make source of distributed MPL-covered files, including modifications, available under MPL. See [Mozilla's FAQ](https://www.mozilla.org/en-US/MPL/2.0/FAQ/) |
| [GPL-3.0-only or GPL-3.0-or-later](https://opensource.org/license/gpl-3.0) | Use or sell the software. Distribute modified or combined covered works under GPL conditions | Provide or offer corresponding source as applicable and license the covered combined work under GPL. The or-later identifier lets recipients choose a later GPL version published by the FSF |

Pick **MIT OR Apache-2.0** if broad Rust adoption and proprietary integration are priorities. Pick **MPL-2.0** if you want downstream distributors to share changes to VUMA's covered files while allowing separate proprietary files. Pick **GPL-3.0-or-later** if you want strong reciprocal licensing for distributed covered derivatives, or **GPL-3.0-only** if you want to limit the grant to version 3. Commercial use is allowed by all these licenses.

For future integration, distinguish independently implementing an idea, distributing separate programs together, and incorporating source or distributing a combined covered work. Apache-2.0 code can be included in a GPLv3 combined distribution under GPLv3 terms with applicable notices, while Apache-2.0 and GPL-2.0-only are incompatible for a combined distribution. Offering VUMA under MIT OR Apache-2.0 lets downstream choose the MIT option for their own integration. Choosing a VUMA license cannot relicense someone else's upstream code. Review the exact version, copyright notices and integration boundaries before importing any code. [Apache Software Foundation compatibility guidance](https://www.apache.org/licenses/GPL-compatibility.html)

The selection is recorded in the root license file, source notices, the Cargo workspace's SPDX expression, and README.
