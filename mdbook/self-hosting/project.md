# Sign in, register a passkey, and adopt a Project

1. Open `https://<host>/` and sign in through your Forge OAuth app. Its redirect URI must
   use the Factory host and the sign-in Forge host:

   ```text
   https://<host>/api/sign-in/<forge-host>/callback
   ```
2. Click **Register Passkey** in the Web UI header to bind a WebAuthn passkey.
3. Open the **Projects** tab and adopt your repository (`github`, `forgejo`, `gitea`, or `gitlab`)
   with a Forge token granting repository + issue + merge request read/write permissions.
   - Tokens are sealed immediately under `JIDOKA_SECRET_SEED`.
4. In **Forge SSH for Workers**, enter the repository's SSH URL. Include the port only
   if needed:

   ```text
   ssh://git@host[:port]/owner/repo.git
   ```

   Enter the Forge's public SSH host keys, one OpenSSH key per line, without the hostname.
   Verify the keys against the Forge operator's published fingerprints or a trusted copy from
   the server. Do not trust a key just because an unverified SSH connection presents it.
5. The Project token must also be able to list, add and delete **write-enabled deploy keys**
   for this repository. On GitHub grant fine-grained **Administration: Read and write**;
   on Forgejo/Gitea grant repository write scope and repository admin access; on GitLab use
   `api` scope and a role allowed to manage Project deploy keys. Keep the token valid until
   revocation finishes.

An Outpost can request the SSH route only while its owner has write Access to the Project.
The Factory registers one active Forge key for each authorized Outpost and Project, and
retries revocation after loss of Access, unregistration, or withdrawal of Forge SSH even if
the Outpost is offline. If the Forge refuses registration or revocation, check the Project's
Forge Failure. To remove an adopted Project, first withdraw Forge SSH and let revocation
finish.

A Project id stays bound to its repository even after you remove the Project. You can rotate
its token or change whether the Factory closes completed issues. Use a new Project id for a
different Forge or repository so it does not inherit the old Project's work or approvals.

A sign-in Forge name identifies one identity provider. You can rotate its OAuth credentials, but
use a new name to sign in through a different Forge instance. Removing the old sign-in Forge
does not free its name for a different instance: existing User accounts still refer to that name.
