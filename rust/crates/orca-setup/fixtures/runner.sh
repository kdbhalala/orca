#!/usr/bin/env bash
set -e
echo start
  npm install && pnpm build || exit 1
if exist "a b" (echo yes) else echo no
if not "%X%"=="1" (
  cd sub
  set A=1
  call other.cmd
)
for %%f in (a b
c d) do echo %%f
rem comment ^
echo after-rem
node x.js ^
  --flag ^
  end
echo "quoted ^" & @echo two 2>&1 | findstr x
:label
goto label
echo café ^ 
echo trailing ^

