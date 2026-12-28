'use client'

import React from 'react'
import DashboardSidebar from './Components/DashboardSidebar'
import { communityEnabled, generationMode } from '@/utils/clientRuntime'

const layout = ({ children }: { children: React.ReactNode }) => {
    return (
        <div className='flex pe-4 bg-white'>
            <DashboardSidebar
                showCommunity={communityEnabled()}
                showTemplates={generationMode() !== "smart"}
            />
            <div className='w-full min-w-0'>

                {children}
            </div>
        </div>
    )
}

export default layout
