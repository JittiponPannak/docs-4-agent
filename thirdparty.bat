@echo off
if exist "THIRDPARTY.yml" (
    cargo bundle-licenses --format yaml --output CI.yaml --previous THIRDPARTY.yml --check-previous
) else (
    echo THIRDPARTY.yml not found. Generating a new baseline file...
    cargo bundle-licenses --format yaml --output THIRDPARTY.yml
)
PAUSE