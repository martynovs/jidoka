# Access is granted inside the Factory, not derived from the Forge

A User adopts a Project by showing admin rights on its repository with a Forge token, and becomes the Project's first admin in the Factory; only an admin adds other invited Users and grants them read, write or admin Access. After adoption the Forge need not keep that User an admin, and the token can be replaced with a less privileged one, so the Forge's permissions cannot be the source of Access. A Forge is only the proof of ownership at adoption, and sign-in does not need every Forge the Factory tracks, because rights on a Forge are shown by a token, never by OIDC.

## Considered Options

Deriving Access from the Forge (a User may act on a Project when their Forge account can reach its repository) keeps one system of Access, but it ties every grant of Access to a token that is meant to shrink after adoption, and it cannot give someone read-only sight of a Project they have no Forge rights on. The cost of the chosen way is a second system of Access that only Project admins maintain.
