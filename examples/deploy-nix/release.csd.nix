# A complete deployment config written in Nix.
let
  site = "public";
in {
  path = "workspaces/app";
  commands = [
    "test -s dist/index.html"
    "mkdir -p ${site}"
    "cp dist/index.html ${site}/index.html"
    "echo 'Published ${site}/index.html'"
  ];
}
