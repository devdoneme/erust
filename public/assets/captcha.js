// The "change picture" links on the admin sign-in and password pages: a new captcha each time.
for (const link of document.querySelectorAll('a[data-captcha]')) {
    link.addEventListener('click', (event) => {
        event.preventDefault();
        document.getElementById('letters').src = `${link.dataset.captcha}?new=${Date.now()}`;
    });
}
