# The project page

`index.html` is Palmline's project page: one file, no build step, no pictures
of the game. The workflow [`../.github/workflows/pages.yml`](../.github/workflows/pages.yml)
publishes this folder with GitHub Pages at every push to `main` that changes it.

Once per repository: **Settings → Pages → Build and deployment → Source:
GitHub Actions**. The page is then at `https://<account>.github.io/<repository>/`.

The page finds the repository's address from its own, so it names no account.
