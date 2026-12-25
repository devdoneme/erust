import { createRoot } from 'react-dom/client';
import { App as AntApp, ConfigProvider, Result } from 'antd';
import viVN from 'antd/locale/vi_VN';
import dayjs from 'dayjs';
import 'dayjs/locale/vi';
import { BrowserRouter } from 'react-router-dom';
import { message, start } from './api';
import { Shell } from './App';

dayjs.locale('vi');
const root = createRoot(document.getElementById('root')!);

start().then(
    () => root.render(
        <ConfigProvider locale={viVN}>
            <AntApp>
                <BrowserRouter basename="/admin">
                    <Shell />
                </BrowserRouter>
            </AntApp>
        </ConfigProvider>,
    ),
    (error) => root.render(<Result status="error" title="Không mở được trang quản trị" subTitle={message(error)} />),
);
