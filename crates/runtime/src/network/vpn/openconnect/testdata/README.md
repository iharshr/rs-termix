Synthetic certificates and a TLS private key (`server-key`), generated only for this project's tests.
They are used nowhere else and protect nothing: no real server or client relies on them.
A secret scanner that flags this folder is reporting test material.
