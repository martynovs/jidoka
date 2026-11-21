# Secrets are envelope-encrypted, with the key from a secret manager or a seed in the environment

The Forge tokens the Factory holds, and any other secret it stores, are encrypted in their rows with a data key of their own, and the data keys are encrypted by a key-encryption key that is never stored in the database. The key-encryption key comes from a secret manager where a deployment has one (a cloud key service), and otherwise is derived from a seed in an environment variable; a secret is decrypted only in memory, only when the Factory polls or acts, and is never logged or returned by the API, which shows the last four characters and a way to replace it.

## Considered Options

Plaintext in the database is simplest, but a leaked database or backup would then be a full compromise of every adopted Project under its adopter's name. Keeping only a reference in the database, with the secret in an external manager, separates most strongly but would need a manager in every deployment, a local SQLite run included. Envelope encryption lets the same encrypted column work on SQLite and Postgres, and lets the key-encryption key be rotated by re-encrypting the data keys, not every secret.

## Revisit when

A deployment needs secrets that are never held by the Factory at all.
