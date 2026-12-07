{ ... }:

# Scaffold for a new project. devkit (imported in devenv.yaml) already provides
# bug, secrets, local-code-review, and jujutsu, so don't repeat those here.
{
  packages = [
    # project-specific packages
  ];

  # enterShell = ''
  #   project-specific setup; concatenated onto devkit's
  # '';
}
