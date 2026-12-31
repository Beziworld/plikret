# Tested hosting providers

[README](../../README.en.md) · [Guide](guide.md) · [Polski](../pl/hosting.md)

**The list is still empty.** Automated tests run against local servers, and we have not tested any provider on a live account yet.

| Provider | Protocol | Server software | Plikret version | Date | Result |
|:--|:--|:--|:--|:--|:--|

## How to test a provider

Use an empty folder and a TEST profile.

1. Connect and compare the fingerprint of the key or certificate with the data from the provider.
2. Upload a folder with a file larger than 100 MB, an empty file and a name with accented letters.
3. Interrupt the upload of the large file by disconnecting the network and check that it finishes.
4. Change one file, deploy it with a plan and restore it from the history.
5. Rename something, change permissions and delete a folder.

[Report](https://github.com/Beziworld/plikret/issues) the result without the address, user name or password.
