document.documentElement.classList.add('js');

// Leaves empty fields out of the address.
window.tidy = (form) => {
    for (const field of form.elements) if (field.name && field.value === '') field.disabled = true;
};

document.addEventListener('alpine:init', () => {
    Alpine.data('variants', (choices, axes) => ({
        axes,
        picked: {},
        sku: '',
        init() {
            // Starts with one that can be bought.
            const first = choices.find((c) => !c.sold_out) ?? choices[0];
            if (first) this.take(first);
        },
        take(choice) {
            this.picked = { ...choice.options };
            this.sku = choice.sku;
        },
        fits(choice, options) {
            return Object.entries(options).every(([name, value]) => choice.options[name] === value);
        },
        get chosen() {
            return choices.find((c) => c.sku === this.sku);
        },
        possible(name, value) {
            return choices.some((c) => !c.sold_out && this.fits(c, { ...this.picked, [name]: value }));
        },
        // Picking a colour that is not made in this size moves to one that is.
        pick(name, value) {
            const wanted = { ...this.picked, [name]: value };
            const own = choices.filter((c) => c.options[name] === value);
            const next = own.find((c) => this.fits(c, wanted)) ?? own.find((c) => !c.sold_out) ?? own[0];
            if (next) this.take(next);
            this.$dispatch('variant', this.chosen?.image);
        },
    }));
});
