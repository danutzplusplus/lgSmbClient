$env:PATH = "D:\webos\node-v22.23.5-win-x64;$env:PATH"

ares-install --device tv com.dpp.smbexplorer_0.1.3_all.ipk
ares-launch  --device tv com.dpp.smbexplorer

ares-install --device tv --list