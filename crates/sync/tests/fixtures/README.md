`age-0.11-passphrase.age` was generated with the official Rust `age` 0.11.5
library, `Encryptor::with_user_passphrase`, and default parameters. It contains
only `{"version":1,"profiles":[]}`. Its public test passphrase is
`synthetic-legacy-fixture-only`. No user data or credentials are included.

The fixture verifies that upgrades can still read existing binary passphrase
snapshots. During the 0.13.0 upgrade, a standalone test also verified that the
0.11.5 library could decrypt 0.13.0 passphrase ciphertext with the same payload.
