let
  site = "public";
in ''
  mkdir -p ${site}
  cp dist/index.html ${site}/index.html
  test -s ${site}/index.html
  echo "Published ${site}/index.html"
''
