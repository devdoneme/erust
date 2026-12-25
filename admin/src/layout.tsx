import { createContext, useContext, useMemo, useState, type ReactNode } from 'react';
import { ProConfigProvider } from '@ant-design/pro-components';
import { App, ConfigProvider, theme } from 'antd';
import viVN from 'antd/locale/vi_VN';
import { current, put } from './api';

/** The settings of Ant Design Pro's layout, kept with the account. */
export interface Layout {
    navTheme: 'light' | 'realDark';
    colorPrimary: string;
    layout: 'side' | 'top' | 'mix';
    siderMenuType: 'sub' | 'group';
    contentWidth: 'Fluid' | 'Fixed';
    fixedHeader: boolean;
    fixSiderbar: boolean;
    splitMenus: boolean;
    colorWeak: boolean;
    header: boolean;
    footer: boolean;
    menu: boolean;
    menuHeader: boolean;
}

export const DEFAULTS: Layout = {
    navTheme: 'light', colorPrimary: '#1677ff', layout: 'mix', siderMenuType: 'sub', contentWidth: 'Fluid', fixedHeader: true, fixSiderbar: true,
    splitMenus: false, colorWeak: false, header: true, footer: true, menu: true, menuHeader: true,
};

const Context = createContext<[Layout, (change: Partial<Layout>) => Promise<void>]>([DEFAULTS, async () => undefined]);
export const useLayout = () => useContext(Context);

/** One save at a time, so the last choice is also the last one stored. */
let saving: Promise<unknown> = Promise.resolve();

export function LayoutProvider({ children }: { children: ReactNode }) {
    const [layout, setLayout] = useState<Layout>({ ...DEFAULTS, ...current().layout });
    const change = (part: Partial<Layout>) => {
        const next = { ...layout, ...part };
        setLayout(next);
        const mine = saving.then(() => put<boolean>('v1/admin/account/layout', next));
        saving = mine.catch(() => undefined);
        return mine.then(() => undefined);
    };
    const dark = layout.navTheme === 'realDark';
    const look = useMemo(() => ({
        algorithm: dark ? theme.darkAlgorithm : theme.defaultAlgorithm, token: { colorPrimary: layout.colorPrimary },
    }), [dark, layout.colorPrimary]);
    return (
        <Context.Provider value={[layout, change]}>
            <ConfigProvider locale={viVN} theme={look}>
                <ProConfigProvider dark={dark}>
                    <App style={layout.colorWeak ? { filter: 'invert(80%)' } : undefined}>{children}</App>
                </ProConfigProvider>
            </ConfigProvider>
        </Context.Provider>
    );
}
