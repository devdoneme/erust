import { createRoot } from 'react-dom/client';
import { Result } from 'antd';
import dayjs from 'dayjs';
import 'dayjs/locale/vi';
import { BrowserRouter } from 'react-router-dom';
import { message, start } from './api';
import { Shell } from './App';
import { LayoutProvider } from './layout';

dayjs.locale('vi');
// After an upgrade a page that is still open asks for files that are gone.
window.addEventListener('vite:preloadError', () => {
    if (Date.now() - Number(sessionStorage.getItem('reloaded')) < 10_000) return;
    sessionStorage.setItem('reloaded', String(Date.now()));
    window.location.reload();
});
const root = createRoot(document.getElementById('root')!);

start().then(
    () => root.render(
        <LayoutProvider>
            <BrowserRouter basename="/admin">
                <Shell />
            </BrowserRouter>
        </LayoutProvider>,
    ),
    (error) => root.render(<Result status="error" title="Không mở được trang quản trị" subTitle={message(error)} />),
);
