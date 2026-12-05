@echo off
setlocal
cd /d "%~dp0"

where python >nul 2>&1
if %ERRORLEVEL%==0 (
    python "%~dp0build.py" %*
    goto :done
)

where py >nul 2>&1
if %ERRORLEVEL%==0 (
    py -3 "%~dp0build.py" %*
    goto :done
)

echo Python 3 was not found in PATH. Please install Python 3 and try again.
pause
exit /b 1

:done
if %ERRORLEVEL% NEQ 0 (
    echo.
    echo build.py exited with code %ERRORLEVEL%.
    pause
    exit /b %ERRORLEVEL%
)
