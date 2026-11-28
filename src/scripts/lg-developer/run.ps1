$env:PATH = "D:\webos\node-v22.23.5-win-x64;$env:PATH"

ares-setup-device -a tv -i "host=<TV-IP>" -i "port=9922" -i "username=prisoner"
ares-novacom --device tv --getkey        # enter the passphrase from the TV
ares-install --device tv com.dpp.smbexplorer_0.1.0_all.ipk
ares-launch --device tv com.dpp.smbexplorer